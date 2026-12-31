// check = "devswarm-child-gate" (Stop; devswarm-parent-reply-tracker.js and devswarm-child-drain.js build on this script). The Stop gate
// of a DevSwarm child workspace. A Stop guard is never weaker than Node (D74). The silent exits of the Node hook come first, in Node's
// order: the judge-child exit, the switch, the user skip, a supervisor that is not active, a session that is not a child workspace
// (`exitIfInert`), then the stable launchers the hook installs when it is loaded (they must already be current) and the on-disk
// corroboration of the child role (its registered descriptor). Past them the gate answers what Node answers: a continuing stop
// (`stop_hook_active`) records the check time; the mailbox-cron-missing block (Claude only) with its metric line; the report already
// sent this stop episode (the summary projection's `recent` rows, or an authenticated drop-attempt record and its mismatch notice); the
// fresh zero `inbox tick` marker; the child's own unread mail (its descriptor's durable inbox counted with its own reader in the mesh
// store, ah.mesh.countFor) and the native `hivecontrol workspace message-count` probe; the shared stop-policy budgets per stable
// kind (`heartbeat-report`, `inbox`, `inbox-unknown`, `cron-missing`), the cap notice, and the framed block with the heartbeat, drop
// reason, inbox and mailbox-wake texts, with the gate's state file written as Node writes it. What it cannot settle exactly is decided natively and counted (native_unable); see
// the cases are listed at each site: an archived workspace gets its one handover block (the flat-file hint and metrics are
// not reproduced), a session is corroborated by a descriptor or by the payload's directory under the DevSwarm repos directory, a missing
// payload directory is the stand-in, a store the host cannot read exactly leaves the count unknown, a native probe that does not finish
// is an unknown count, a PATH entry that is not absolute resolves against the stand-in, and the gate settings follow the settings chain. Mirrors hooks/devswarm-child-gate.js (`main` and its helpers),
// hooks/lib/stop-policy.js, hooks/lib/devswarm-role.js `isChildWorkspaceCorroborated`, hooks/lib/devswarm-wake.js `wakeReassert`,
// hooks/lib/block-message.js `frame` and hooks/lib/skip-cmd.js. Builds on devswarm-child-role.js (script.includes). Keys and texts:
// workspace_gates.toml (devswarm_gates.*), workspace_role.toml.
'use strict';

function dgNonEmpty(name) { var v = ah.env.get(name); return v !== null && v.trim() !== ''; }
// The same child definition as the parent gate (spawn.childWorkspace), so exactly one of the two applies to a Stop event. Answered from the
// workspace row the daemon already holds (spawn.childServed); only a cold role (none held yet) waits for the lookup.
function dgChild() { return spawn.childServed(ah.cfg('devswarm_gates.source_branch_env'), true); }

function dgActive(mailCheck) {
  if (ah.env.get(ah.cfg('devswarm_gates.kill_env')) === ah.cfg('devswarm_gates.kill_env_value')) return false;
  var mode = ah.settings.enum('devswarm_gates.supervisor_mode');
  if (mode === ah.cfg('devswarm_gates.mode_off')) return false;
  if (mode === ah.cfg('devswarm_gates.mode_on')) return true;
  if (mailCheck && ah.harness.name() === ah.cfg('mesh_write.native_harness')) { var h = spawn.harnessServed(true); return h !== null && h.workspaceId != null; }
  return dgNonEmpty(ah.cfg('devswarm_gates.repo_id_env'));
}

// `devswarm-primary-gate.js` `inert`: the hook would exit silently before doing anything (child role).
function dgInertForChild(switchKey, guard) {
  return !ah.settings.bool(switchKey) || (guard !== null && ah.settings.skipped(guard)) || !dgActive(guard !== null) || !dgChild();
}

// Only id characters (letters, digits and devswarm_gates.readside_id_extra) and no `..`.
function dgIdChars(id) {
  var extra = ah.cfg('devswarm_gates.readside_id_extra');
  return id !== '' && id.indexOf('..') < 0 && id.split('').every(function (c) { return /[A-Za-z0-9]/.test(c) || extra.indexOf(c) >= 0; });
}
// `isSafeId` of companion/lib/liveness.js.
function dgSafeId(id) { return typeof id === 'string' && id !== '.' && dgIdChars(id); }

// ---- the gate ------------------------------------------------------------------------------------------------------------

function cgDirRel() { return ah.cfg('devswarm_role.pg_devswarm_dir'); }
function cgFinite(v) { return typeof v === 'number' && isFinite(v); }
// The child's own id: the one self-identity resolver the role guard and the mesh verbs share (#1270), so the id the gate asks for is the
// id `mesh heartbeat` is allowed to name.
function cgBuilder() {
  return spawn.selfIdServed(ah.cfg('devswarm_gates.readside_builder_env'));
}

// JSON.parse(readFileSync(p)) inside Node's try/catch: undefined when it throws (absent, unreadable, not JSON), else the value. A file
// over the read cap or a parse the interpreter cannot finish counts as absent (counted).
function cgJson(p) {
  var r = jx.read(p);
  if (r.big) { ah.unable('devswarm-child-gate:json_big'); return undefined; }
  if (r.text === undefined) return undefined;
  var j = jx.parse(r.text);
  if (j.unsure) { ah.unable('devswarm-child-gate:json_unsure'); return undefined; }
  return j.invalid ? undefined : j.v;
}

// A numeric or boolean gate setting: its value along the settings chain (the shipped default when nothing sets it).
function cgSetDefault(key) {
  return typeof ah.cfg(key).default === 'boolean' ? ah.settings.bool(key) : ah.settings.num(key);
}

function cgClaude() {
  var raw = ah.env.get(ah.cfg('devswarm_role.agent_env'));
  return (raw === null ? '' : raw.trim().toLowerCase()) === ah.cfg('devswarm_role.claude_agent');
}

// `resolvedId(env)` of devswarm-wake.js: the builder id when it is made only of id characters, else the placeholder.
function cgResolvedId() {
  var b = cgBuilder(), extra = ah.cfg('devswarm_gates.readside_id_extra');
  var ok = b !== null && b !== '' && b.split('').every(function (c) { return /[A-Za-z0-9]/.test(c) || extra.indexOf(c) >= 0; });
  return ok ? b : ah.cfg('devswarm_role.id_placeholder');
}

function cgDq(s) { return '"' + s.replace(/["\\$`]/g, function (c) { return '\\' + c; }) + '"'; }

// `wakeReassertLine(env, true)`: the child's mailbox-wake re-verify line (Claude only).
function cgWakeLine(l) {
  if (!cgClaude()) return '';
  var id = cgResolvedId();
  var tick = text.render(ah.cfg('devswarm_gates.cg_wake_tick'), { id: id, verb: l.verb });
  var watch = l.watcher ? text.render(ah.cfg('devswarm_role.pg_wake_watch'), { watcher: cgDq(l.bin), wverb: l.wverb }) : '';
  return text.render(ah.cfg('devswarm_role.pg_wake_line'), { cli: cgDq(l.bin), verb: l.verb, cron: dwWakeCron(), tick: tick, watch: watch, id: id });
}

// `frame({ guard, headline, why, override, body })` of hooks/lib/block-message.js with the gate's own texts and skip command.
// The headline: names the unmet duties (the kinds this block was consumed for) so the visible line says what is missing; the generic headline when none maps.
function cgHeadline(kinds) {
  var names = {};
  names[ah.cfg('devswarm_gates.cg_kind_cron')] = ah.cfg('devswarm_gates.cg_duty_cron');
  var fresh = ah.cfgNum('devswarm_gates.cg_report_fresh_ms');
  names[ah.cfg('devswarm_gates.cg_kind_report')] = fresh > 0 ? text.render(ah.cfg('devswarm_gates.cg_duty_report'), { min: Math.max(1, Math.round(fresh / 60000)) }) : ah.cfg('devswarm_gates.cg_duty_report_episode');
  names[ah.cfg('devswarm_gates.cg_kind_inbox')] = ah.cfg('devswarm_gates.cg_duty_inbox');
  names[ah.cfg('devswarm_gates.cg_kind_unknown')] = ah.cfg('devswarm_gates.cg_duty_unknown');
  var list = (kinds || []).filter(function (k) { return Object.prototype.hasOwnProperty.call(names, k); }).map(function (k) { return names[k]; });
  return list.length === 0 ? ah.cfg('devswarm_gates.cg_headline') : text.render(ah.cfg('devswarm_gates.cg_headline_duties'), { duties: list.join(ah.cfg('devswarm_gates.cg_duty_sep')) });
}

// The command that clears an owed report, with this child's id filled in: the first form of cg_report_cmds whose whole "Do instead"
// line fits cg_line_max, else the last one. '' when the id is not known.
function cgReportCmd() {
  var id = cgResolvedId();
  if (id === ah.cfg('devswarm_role.id_placeholder')) return '';
  var args = { bin: dwEngineCmd('devswarm_role.engine_bin', ah.cfg('devswarm_gates.cg_report_home')), verb: ah.cfg('devswarm_role.engine_verb'), id: id };
  var forms = ah.cfg('devswarm_gates.cg_report_cmds'), max = ah.cfgNum('devswarm_gates.cg_line_max') - ah.cfg('guardkit.msg_labels').instead.length, cmd = '';
  for (var i = 0; i < forms.length; i++) { cmd = text.render(forms[i], args); if (cmd.length <= max) break; }
  return cmd;
}

// The block with the command whole on its own "Do instead" line: the saved instructions are named on the line after it, so the two
// together never turn the command into a link.
function cgCommandMessage(guard, msg, cmd, sid) {
  var path = text.saveDetails(guard, Object.assign({}, msg, { instead: cmd }), sid);
  var head = text.message('block', guard, Object.assign({}, msg, { instead: cmd, details: false, skipSave: true }), sid);
  return path ? head + '\n' + ah.cfg('guardkit.msg_labels').details + path : head;
}

function cgFrame(body, ctx, kinds) {
  var guard = ah.cfg('devswarm_gates.child_gate_guard_name');
  var cli = dwEngineCmd('devswarm_role.engine_bin', ah.env.get(ah.cfg('env.home')) || '');
  var skip = text.render(ah.cfg('devswarm_role.pg_skip_cmd'), { cli: dwShWord(cli), verb: ah.cfg('devswarm_role.engine_verb'), guard: guard });
  var msg = {
    what: cgHeadline(kinds),
    instead: ah.cfg('devswarm_gates.cg_short_instead'),
    why: ah.cfg('devswarm_gates.cg_why'), override: skip,
    extra: [body], details: true,
  };
  var cmd = (kinds || []).indexOf(ah.cfg('devswarm_gates.cg_kind_report')) >= 0 ? cgReportCmd() : '';
  var reason = cmd === '' ? text.message('block', guard, msg, ctx.sid) : cgCommandMessage(guard, msg, cmd, ctx.sid);
  var reply = stopReblock.finish(guard, ctx.p, { exact: { code: 0, out: text.blockJson(reason), err: '' } }, { body: body, workspace: cgBuilder(), durable: ctx.durable, native: ctx.native });
  ctx.err += reply.exact.err;
  return reply.exact.out;
}

// ---- the planned writes (applied at the end) --------------------------------------------------------------

function cgPut(ctx, rel, body) {
  if (!Object.prototype.hasOwnProperty.call(ctx.files, rel)) ctx.order.push(rel);
  ctx.files[rel] = body;
}
// The text of a home file as this run left it: {text} (planned or on disk), {absent: true} or {big: true}.
function cgRead(ctx, rel) {
  if (Object.prototype.hasOwnProperty.call(ctx.files, rel)) return { text: ctx.files[rel] };
  return jx.read(ctx.home + '/' + rel);
}

// ---- the shared stop policy (hooks/lib/stop-policy.js) ----------------------------------------------------------------------

function cgPolicyRel(ctx) {
  return cgDirRel() + '/' + ah.cfg('devswarm_gates.cg_policy_dir') + '/' + ctx.sid.replace(/[^A-Za-z0-9_.-]/g, '_') + '.json';
}
// The budget map, {} for an absent or corrupt file (Node's readBuckets), or null for a valid file this engine cannot read exactly (over the
// read cap, or a value only JavaScript reads): its buckets are other hooks' counts too, so it is neither counted against nor rewritten.
function cgBuckets(ctx) {
  var r = cgRead(ctx, cgPolicyRel(ctx));
  if (r.big) { ah.unable('devswarm-child-gate:budget_big'); return null; }
  if (r.text === undefined) return {};
  var j = jx.parse(r.text);
  if (j.unsure) { ah.unable('devswarm-child-gate:budget_unsure'); return null; }
  return !j.invalid && j.v && typeof j.v === 'object' && !Array.isArray(j.v) ? j.v : {};
}
function cgKey(ctx, kind) { return ctx.sid + '|' + ah.cfg('devswarm_gates.cg_hook') + '|' + kind; }

// `consume(home, sessionId, hook, kinds, cap, now)`: {block, persisted, open}. `capOf(kind)` is the budget of one kind; `open` lists the
// kinds that still had budget, the only ones this block may name (a spent kind has yielded). The write is planned; its failure is handled at apply time.
function cgConsume(ctx, kinds, capOf) {
  var buckets = cgBuckets(ctx), counts = {}, open = [];
  // a budget that cannot be updated exactly is not persisted: the gate fails open, as it does for a budget the disk refuses (no loop)
  if (buckets === null) return { block: false, persisted: false, open: [] };
  kinds.forEach(function (k) {
    if (Object.prototype.hasOwnProperty.call(counts, k)) return;
    var b = buckets[cgKey(ctx, k)];
    counts[k] = b && cgFinite(b.count) ? b.count : 0;
    if (counts[k] < capOf(k)) open.push(k);
  });
  if (!open.length) return { block: false, persisted: true, open: [] };
  open.forEach(function (k) {
    counts[k] += 1;
    buckets[cgKey(ctx, k)] = { count: counts[k], lastAt: ctx.now };
  });
  // Node persists the budget at once and its answer depends on that write, so it is made here; every caller has finished the reads
  var rel = cgPolicyRel(ctx), body = JSON.stringify(buckets);
  var before = Object.prototype.hasOwnProperty.call(ctx.files, rel) ? ctx.files[rel] : null;
  ah.commit();
  if (ah.state.writeAtomic(rel, body)) { cgForget(ctx, rel); return { block: true, persisted: true, open: open }; }
  // the disk refused: no block, and the budget file as an earlier clear of this run left it (Node wrote that one first)
  if (before === null || ah.state.writeAtomic(rel, before)) cgForget(ctx, rel);
  return { block: false, persisted: false, open: [] };
}

// A planned write that has been made (or can no longer be made): later reads go to the disk.
function cgForget(ctx, rel) {
  delete ctx.files[rel];
  ctx.order = ctx.order.filter(function (r) { return r !== rel; });
}

// `clear(home, sessionId, hook, kinds?)`.
function cgClear(ctx, kinds) {
  var buckets = cgBuckets(ctx);
  if (buckets === null) return; // never rewrite a budget file that was not read in full
  var prefix = ctx.sid + '|' + ah.cfg('devswarm_gates.cg_hook') + '|', changed = false;
  var only = kinds ? kinds.map(function (k) { return prefix + k; }) : null;
  Object.keys(buckets).forEach(function (k) {
    if (k.indexOf(prefix) !== 0) return;
    if (only && only.indexOf(k) < 0) return;
    delete buckets[k];
    changed = true;
  });
  if (changed) cgPut(ctx, cgPolicyRel(ctx), JSON.stringify(buckets));
}

// ---- the gate's own state file ----------------------------------------------------------------------------------------------

function cgReadState(ctx) {
  var parsed = cgJson(ctx.home + '/' + ctx.stateRel);
  if (parsed && typeof parsed === 'object') {
    return {
      blocks: cgFinite(parsed.blocks) ? parsed.blocks : 0,
      lastBlockAt: cgFinite(parsed.lastBlockAt) ? parsed.lastBlockAt : 0,
      totalBlocks: cgFinite(parsed.totalBlocks) ? parsed.totalBlocks : 0,
      lifetimeCapLogged: parsed.lifetimeCapLogged === true,
      nonceFailClosedLogged: parsed.nonceFailClosedLogged === true,
      mismatchLogged: parsed.mismatchLogged === true,
      lastCheckAt: cgFinite(parsed.lastCheckAt) ? parsed.lastCheckAt : 0,
    };
  }
  return { blocks: 0, lastBlockAt: 0, totalBlocks: 0, lifetimeCapLogged: false, nonceFailClosedLogged: false, mismatchLogged: false, lastCheckAt: 0 };
}
function cgWriteState(ctx, state) { cgPut(ctx, ctx.stateRel, JSON.stringify(state)); }

// ---- reads ------------------------------------------------------------------------------------------------------------------

// The payload's working directory (Node falls back to its own: the stand-in directory, counted).
function cgCwd(ctx) {
  var c = ctx.p.cwd;
  if (typeof c !== 'string' || c === '' || c.charAt(0) !== '/') { ah.unable('devswarm-child-gate:cwd_stand_in'); return hookProc.cwd(ctx.p); }
  return c;
}

function cgDescPath(ctx, id) { return ctx.home + '/' + cgDirRel() + '/' + ah.cfg('devswarm_role.pg_dir_workspaces') + '/' + id + '.json'; }

// `isChildWorkspaceCorroborated(env, home, process.cwd())`: a registered descriptor, else the DevSwarm worktree layout around the Node
// hook's own working directory (the payload's, else the stand-in), which can hold only when the repos directory exists.
function cgCorroborated(ctx) {
  var id = cgBuilder();
  if (id !== null && id.trim() !== '' && dgIdChars(id)) {
    var p = cgDescPath(ctx, id);
    if (ah.fs.isFile(p)) return true;
    if (ah.fs.lstat(p) !== null) ah.unable('devswarm-child-gate:descriptor_not_file'); // there but no readable file: not a descriptor
  }
  var cwd = hookProc.cwd(ctx.p), cwdReal = ah.fs.realpath(cwd) || cwd;
  if (ah.harness.inWorkspace(cwdReal)) return true; // the serving harness's own workspace markers (none serving: false)
  var reposDir = ctx.home + '/' + ah.cfg('devswarm_gates.cg_repos_dir'); // the legacy DevSwarm layout, always also checked
  if (ah.fs.lstat(reposDir) === null) return false;
  var rootReal = ah.fs.realpath(reposDir) || reposDir;
  return (cwdReal + '/').indexOf(rootReal + '/') === 0;
}

// The worktree root and project key of the payload's working directory (alreadyReportedThisEpisode / findRecentDropAttempt), or null.
function cgRepoKey(ctx) {
  if (ctx.key !== undefined) return ctx.key;
  var c = ah.repo.context(cgCwd(ctx));
  if (c.unsure) ah.unable('devswarm-child-gate:repo_context');
  ctx.key = null;
  if (!c.unsure && c.root) ctx.key = ah.mesh.repoKey(c.root); // an unresolvable project has no key: no report is found, so the stop is not excused
  return ctx.key;
}

// `alreadyReportedThisEpisode`: a `recent` row of the project's summary sent by this child since `since`.
function cgReported(ctx, since) {
  var id = cgBuilder();
  if (!dgSafeId(id)) return false;
  var key = cgRepoKey(ctx);
  if (!key) return false;
  var r = jx.read(ctx.home + '/' + cgDirRel() + '/' + ah.cfg('devswarm_role.pg_dir_summaries') + '/' + key + '.json');
  if (r.big) { ah.unable('devswarm-child-gate:summary_big'); return false; }
  if (r.text === undefined) return false;
  var raw = r.text.trim();
  if (!raw) return false;
  var j = jx.parse(raw);
  if (j.unsure) { ah.unable('devswarm-child-gate:summary_unsure'); return false; }
  if (j.invalid) return false;
  var recent = j.v && Array.isArray(j.v.recent) ? j.v.recent : [];
  return recent.some(function (x) { return x && x.from === id && cgFinite(x.ts) && x.ts >= since; });
}

// #844 item 3: this child's latest heartbeat (devswarm heartbeats/<builder id>.json, written by `mesh heartbeat` with or without a
// summary) or summary row at or after `since`. The duty is a recent report, not one per turn: a heartbeat from the previous turn counts
// for devswarm_gates.cg_report_fresh_ms (0 = off, only this episode's report counts).
function cgBeatSince(ctx, since) {
  var id = cgBuilder();
  if (!dgSafeId(id)) return false;
  var r = jx.read(ctx.home + '/' + cgDirRel() + '/' + ah.cfg('mesh_write.dir_heartbeats') + '/' + id + ah.cfg('mesh_write.json_suffix'));
  if (r.big || r.text === undefined) return false;
  var j = jx.parse(r.text.trim());
  if (j.unsure || j.invalid || !j.v || typeof j.v !== 'object') return false;
  return j.v.id === id && cgFinite(j.v.ts) && j.v.ts >= since && j.v.ts <= ctx.now + ah.cfgNum('devswarm_gates.cg_report_skew_ms');
}
function cgReportedFresh(ctx) {
  var fresh = ah.cfgNum('devswarm_gates.cg_report_fresh_ms');
  if (!(fresh > 0)) return false;
  return cgBeatSince(ctx, ctx.now - fresh) || cgReported(ctx, ctx.now - fresh);
}

// Why no report is owed yet although none was sent (T-1188), one of the reasons devswarm_gates.cg_report_excuses lists, or '':
// `start` this context began less than cg_report_fresh_ms ago (the SessionStart marker of the emit-dedupe store), so nobody can have been
// silent that long; `work` an agent of this session runs, whose end wakes it; `tasks` every open task states what it
// waits on (the owner, an agent, another task), each for nudges.hold.hold_max_ms at most, so a lead that forgets its wait is asked again.
// A reason that cannot be read excuses nothing.
function cgExcused(ctx) {
  var on = ah.cfg('devswarm_gates.cg_report_excuses'), p = ctx.p, reads = {
    start: function () {
      var fresh = ah.cfgNum('devswarm_gates.cg_report_fresh_ms'), mark = p.session_id ? dedupe.readState(dedupe.stateRel(String(p.session_id)))[ah.cfg('emit_dedupe.reset_key')] : null;
      return !!mark && cgFinite(mark.resetAt) && mark.resetAt <= ctx.now && ctx.now - mark.resetAt < fresh;
    },
    work: function () {
      // a named teammate counts while the tracker sees it working, not idle between turns; a shell or Monitor never does: a mail watch
      // runs as long as the session and would silence this duty for good
      return tk.agentRuns(cgRows(ctx)) || cgRows(ctx).some(function (r) { return r.teammate === true && r.live === true && !ah.transcript.trackedIdle(r.id, ctx.tracked); });
    },
    tasks: function () {
      var r = tk.tasksOf(ctx.home, p.session_id ? String(p.session_id) : undefined, typeof p.transcript_path === 'string' ? p.transcript_path : undefined, 'guard', true);
      if (r.unsure || r.unreadable) return false;
      var open = (r.tasks || []).filter(tk.isOpen), rows = open.length ? cgRows(ctx) : [];
      if (!open.length) return false;
      holdClock.open(ctx.home, ah.cfg('paths.base_dir') + '/' + ah.cfg('devswarm_gates.cg_hold_prefix') + ctx.sid.replace(/[^A-Za-z0-9_.-]/g, '_'), ctx.now, p.transcript_path);
      try {
        // every task is read, so each hold keeps its clock; a task behind an open one waits through that one
        var free = open.filter(function (t) { return holdClock.waitReason(t) === '' && !tk.blockedOnLive(t, rows) && !tk.openBlocked(t, open); });
        holdClock.close();
        return free.length === 0;
      } finally { holdClock.state = null; }
    },
  };
  for (var i = 0; i < on.length; i++) {
    try { if (reads[on[i]] && reads[on[i]]()) return on[i]; } catch (e) { ah.unable('devswarm-child-gate:excuse_' + on[i]); }
  }
  return '';
}

// The agents and background jobs of this session (tk.coverRows, the rows every Stop gate reads), read once per Stop.
function cgRows(ctx) {
  if (ctx.rows === undefined) {
    var tp = typeof ctx.p.transcript_path === 'string' ? ctx.p.transcript_path : '';
    ctx.tracked = tp === '' ? [] : ah.transcript.trackedAgents(ctx.p);
    ctx.rows = tp === '' ? [] : tk.coverRows(ah.transcript.agents(tp), ctx.tracked);
  }
  return ctx.rows;
}

// Whether this child sent Orca mail to its parent since `since`: true, false, or null when a lookup failed or ran out of time (unknown).
// Counted: a message from the child's own address to an address of its parent workspace, and its reply in a thread a parent address opened
// (to that sender or to a run). Off, another harness, or a child or parent that cannot be named: false.
function cgOrcaMail(ctx, since) {
  if (!ah.settings.bool('devswarm_gates.sw_orca_mail') || ah.harness.name() !== ah.cfg('mesh_write.native_harness')) return false;
  var prefix = ah.cfg('harness.mailbox_session_prefix');
  var handle = ah.harness.envIdentity(ah.cfg('harness.field_terminal_handle')), session = ah.harness.envIdentity(ah.cfg('harness.field_session_id'));
  var own = [handle, session === null ? null : prefix + session].filter(Boolean);
  if (!own.length) return false;
  var deadline = ah.clock.now() + ah.cfgNum('devswarm_gates.cg_orca_mail_budget_ms'), failed = false;
  var rows = function (op, args) {
    var left = deadline - ah.clock.now(), r = left > 0 && !failed ? ah.harness.run(op, args, { timeoutMs: left }) : null;
    if (r === null || !r.ok || r.truncated) { failed = true; return []; }
    return r.rows || [];
  };
  var none = function () { return failed ? null : false; };
  var agents = rows('agent.list', {}), terms = rows('terminal.list', {});
  var me = agents.filter(function (a) { return session !== null && a.session_id === session; })[0]
    || terms.filter(function (t) { return handle !== null && t.handle === handle; })[0];
  if (!me || !me.worktree_id) return none();
  var mine = rows(ah.cfg('devswarm_gates.cg_orca_info_op'), { id: me.worktree_id })[0], parent = mine && mine.parent;
  if (!parent) return none();
  var parents = agents.filter(function (a) { return a.worktree_id === parent && a.session_id; }).map(function (a) { return prefix + a.session_id; })
    .concat(terms.filter(function (t) { return t.worktree_id === parent && t.handle; }).map(function (t) { return t.handle; }));
  if (!parents.length) return none();
  var mail = rows(ah.cfg('devswarm_gates.cg_orca_log_op'), {}), byId = Object.create(null), run = ah.cfg('devswarm_gates.cg_orca_run_prefix');
  mail.forEach(function (m) { if (m.id) byId[m.id] = m; });
  var sent = mail.some(function (m) {
    if (own.indexOf(m.from) < 0 || !(Date.parse(m.at) >= since)) return false;
    if (parents.indexOf(m.to) >= 0) return true;
    var opened = m.thread ? byId[m.thread] : null;
    return !!opened && parents.indexOf(opened.from) >= 0 && (m.to === opened.from || String(m.to).indexOf(run) === 0);
  });
  return sent ? true : none();
}

// `findRecentDropAttempt`: the freshest drop-attempt record of this project since `since` that this hook authenticates (its reader
// nonce, or a session id of its own descriptor), and the mismatch diagnosis of an own-id record that authenticates against neither.
function cgDrop(ctx, since, diag) {
  var id = cgBuilder();
  if (!dgSafeId(id)) return null;
  var key = cgRepoKey(ctx);
  if (!key) return null;
  var nonce = ah.mesh.readerNonce(); // null when it cannot be derived: no record authenticates by nonce
  var own = [];
  var desc = cgJson(cgDescPath(ctx, id));
  if (desc && typeof desc === 'object' && desc.sessionId !== null && desc.sessionId !== undefined && String(desc.sessionId) !== '') own.push(String(desc.sessionId));
  var base = ctx.home + '/' + cgDirRel() + '/' + ah.cfg('devswarm_gates.cg_attempts_dir'), ext = ah.cfg('devswarm_gates.cg_attempts_ext');
  var dir = base + '/' + key, sources = [];
  var names = ah.fs.readdir(dir);
  if (names === null && ah.fs.isDir(dir)) ah.unable('devswarm-child-gate:attempts_listing_big'); // the entries listed are the ones read
  (names || []).forEach(function (n) { if (n.slice(-ext.length) === ext) sources.push(dir + '/' + n); });
  if (ah.fs.isFile(base + '/' + key + ext)) sources.push(base + '/' + key + ext);
  var latest = null, mismatch = null;
  sources.forEach(function (f) {
    var r = jx.read(f);
    if (r.big) { ah.unable('devswarm-child-gate:attempt_file_big'); return; }
    if (r.text === undefined) return;
    r.text.split('\n').filter(Boolean).forEach(function (line) {
      var j = jx.parse(line);
      if (j.unsure) { ah.unable('devswarm-child-gate:attempt_line_unsure'); return; }
      if (j.invalid) return;
      var row = j.v;
      if (!row || !cgFinite(row.ts) || row.ts < since) return;
      var nonceMatch = typeof nonce === 'string' && typeof row.instanceNonce === 'string' && row.instanceNonce === nonce;
      var sessionMatch = typeof row.sessionId === 'string' && row.sessionId !== '' && own.indexOf(row.sessionId) >= 0;
      // without an own session id Node scans every descriptor of the identity family for one: not done here, the record is a mismatch (counted)
      if (!nonceMatch && !sessionMatch && own.length === 0 && typeof row.sessionId === 'string' && row.sessionId !== '') ah.unable('devswarm-child-gate:identity_family_scan');
      if (!nonceMatch && !sessionMatch) {
        if (row.id === id && (!mismatch || row.ts > mismatch.ts)) mismatch = row;
        return;
      }
      if (!latest || row.ts > latest.ts) latest = row;
    });
  });
  var plen = ah.cfgNum('devswarm_gates.cg_nonce_prefix_len');
  if (!latest && mismatch) {
    diag.mismatch = {
      row: typeof mismatch.instanceNonce === 'string' ? mismatch.instanceNonce.slice(0, plen) : null,
      own: typeof nonce === 'string' ? nonce.slice(0, plen) : null,
    };
  }
  return latest;
}

// `describeDropAttempt`: the whitelisted label and remedy of a known drop reason, else the generic text.
function cgDescribeDrop(drop) {
  var reason = typeof drop.reason === 'string' ? drop.reason : null;
  var labels = ah.cfg('devswarm_gates.cg_drop_labels'), remedies = ah.cfg('devswarm_gates.cg_drop_remedies');
  var label = reason !== null && Object.prototype.hasOwnProperty.call(labels, reason) ? labels[reason] : null;
  var remedy = reason !== null && Object.prototype.hasOwnProperty.call(remedies, reason) ? remedies[reason] : null;
  if (remedy) remedy = remedy.split(ah.cfg('devswarm_role.id_placeholder')).join(cgResolvedId());
  if (label && remedy) return text.render(ah.cfg('devswarm_gates.cg_drop_known'), { label: label, remedy: remedy });
  return ah.cfg('devswarm_gates.cg_drop_unknown');
}

// `readDurableUnread`: {known, count} of the child's own mailbox (its descriptor's inbox, with the project's store when its worktree
// names one). A store the host cannot read exactly leaves the count unknown (counted).
function cgDurable(ctx) {
  if (ctx.durable !== undefined) return ctx.durable;
  var none = { known: false, count: 0 }, id = cgBuilder();
  if (!dgSafeId(id)) { ctx.durable = none; return none; }
  var desc = cgJson(cgDescPath(ctx, id));
  if (!desc || typeof desc !== 'object' || !desc.inboxPath) { ctx.durable = none; return none; }
  var inbox = desc.inboxPath, cursor = desc.cursorPath, wt = desc.worktreePath;
  if (typeof inbox !== 'string' || inbox.charAt(0) !== '/') { ah.unable('devswarm-child-gate:inbox_path'); inbox = typeof inbox === 'string' ? hookProc.resolve(ctx.p, inbox) : null; } // resolved against the stand-in directory
  if (inbox === null) { ctx.durable = none; return none; }
  if (cursor === undefined || cursor === null || cursor === '' || cursor === false || cursor === 0) cursor = null;
  else if (typeof cursor !== 'string' || cursor.charAt(0) !== '/') { ah.unable('devswarm-child-gate:cursor_path'); cursor = typeof cursor === 'string' ? hookProc.resolve(ctx.p, cursor) : null; }
  var key = null, keyUnsure = false;
  if (wt) {
    if (typeof wt !== 'string') ah.unable('devswarm-child-gate:worktree_shape');
    else { var kd = ah.mesh.repoKeyDetail(wt); key = kd.key; keyUnsure = kd.unsure === true; }
  }
  // a project or a store the host cannot read exactly is an UNKNOWN count (Node's readDurableUnread `unknown: true`): never "0 unread",
  // so the satisfaction paths refuse to clear on it and the inbox-unknown block budget applies
  var c = keyUnsure ? { known: false, unread: 0, unsure: true } : ah.mesh.countFor(key, id, inbox, cursor, ctx.now);
  if (c.unknown === true || c.unsure === true) {
    ctx.durable = { known: false, count: 0, unknown: true, reason: typeof c.reason === 'string' && c.reason !== '' ? c.reason : ah.cfg('devswarm_gates.cg_unknown_reason_default') };
    return ctx.durable;
  }
  ctx.durable = { known: !!c.known, count: c.known ? c.unread : 0 };
  return ctx.durable;
}

// `probeNativeMessageCount`: a count, 'absent' (no hivecontrol on the PATH) or null (it failed: unknown). A PATH the engine cannot
// search exactly as Node's spawn does, and a probe that does not finish, give an unknown count (counted).
// The probe runs by the ABSOLUTE file this search found, never by name (no second PATH search): through the serving harness's msg.count
// op (ah.harness.run, opts.bin) when that op IS the configured probe, else by the allowlisted direct ah.exec; a harness that did not run
// the probe (and was not killed) falls back to dev's bare-name ah.exec. A harness the gate does
// not own (devswarm_gates.cg_probe_harnesses) uses its own mailbox probe instead (cgNativeOther).
function cgNative(ctx) {
  if (ctx.native !== undefined) return ctx.native;
  var hn = ah.harness.name();
  if (hn !== null && ah.cfg('devswarm_gates.cg_probe_harnesses').indexOf(hn) < 0) return cgNativeOther(ctx);
  var path = ah.env.get(ah.cfg('devswarm_gates.cg_path_env')), prog = ah.cfg('devswarm_gates.cg_probe_program');
  if (path === null || path === '') { ah.unable('devswarm-child-gate:no_path'); ctx.native = 'absent'; return ctx.native; } // nothing to search: no hivecontrol
  var dirs = path.split(':').map(function (d) { if (d !== '' && d.charAt(0) === '/') return d; ah.unable('devswarm-child-gate:path_entry'); return hookProc.base() + (d === '' ? '' : '/' + d); });
  var found = false;
  for (var i = 0; i < dirs.length && !found; i++) {
    var c = dirs[i] + '/' + prog;
    if (ah.fs.lstat(c) === null) continue;
    // a candidate that is there but no regular file (a directory, a dangling link): Node's spawn reads it as EACCES, an unknown count
    if (!ah.fs.isFile(c)) { ah.unable('devswarm-child-gate:probe_not_file'); ctx.native = null; return null; }
    found = c;
  }
  if (!found) { ctx.native = 'absent'; return ctx.native; }
  var args = ah.cfg('devswarm_gates.cg_probe_args'), opts = { timeoutMs: ah.cfgNum('devswarm_gates.cg_probe_timeout_ms') }, r;
  if (hn !== null && ah.harness.opIs(ah.cfg('mesh_write.op_msg_count'), prog, args)) {
    opts.bin = found;
    var h = ah.harness.run(ah.cfg('mesh_write.op_msg_count'), {}, opts);
    // killed at the timeout: no finished run (an output past the cap is truncated below). The harness path did not run the probe at all
    // (the op was refused, e.g. an edited, unreviewed harness file, or `found` is not executable while a later PATH entry is): dev's own
    // direct path, the probe by bare name through the allowlisted ah.exec, so the verdict equals dev's.
    if (h.served && h.ran) r = h.killed ? null : { status: h.status, stdout: h.raw, truncated: h.truncated };
    else r = h.killed ? null : ah.exec(prog, args, { timeoutMs: opts.timeoutMs });
  } else r = ah.exec(found, args, opts);
  if (r === null || r.truncated) { ah.unable('devswarm-child-gate:probe_unfinished'); ctx.native = null; return null; } // it did not finish: an unknown count
  var n = null;
  if (r.status === 0) {
    var m = String(r.stdout || '').trim().match(new RegExp(ah.cfg('devswarm_gates.cg_probe_count_re')));
    if (m) {
      var v = parseInt(m[0], 10);
      n = isFinite(v) && v >= 0 ? v : null;
    }
  }
  // the engine's own wake prompts stay pending natively (a task nothing accepts) and are never mail: the child's last pull counted them
  if (n !== null && n > 0) n = Math.max(0, n - cgNativeWake(ctx));
  ctx.native = n;
  return n;
}

// The session's own native mailbox: {address, chat}. The terminal handle, else on the native harness the chat's session id with its
// selector prefix: the CLI answers a BARE session id with an empty listing, which would read as "no mail". address is null for neither.
// The env-backed fields only: no identity lookup runs.
function cgMailbox() {
  var handle = ah.harness.envIdentity(ah.cfg('harness.field_terminal_handle'));
  if (handle !== null || ah.harness.name() !== ah.cfg('mesh_write.native_harness')) return { address: handle, chat: false };
  var session = ah.harness.envIdentity(ah.cfg('harness.field_session_id'));
  return { address: session === null ? null : ah.cfg('harness.mailbox_session_prefix') + session, chat: session !== null };
}

// The command that clears the session's native mail, as the block texts name it: {read, act, clears}. On a harness with a
// devswarm_gates.cg_native_read row and an address of its own it is that harness's consuming check of the own mailbox (`inbox pull` only
// copies native mail there, T-1169), else the mesh pull.
function cgNativeRead(args) {
  var name = ah.harness.name(), reads = ah.cfg('devswarm_gates.cg_native_read'), acts = ah.cfg('devswarm_gates.cg_native_act');
  var own = name !== null && Object.prototype.hasOwnProperty.call(reads, name) ? cgMailbox().address : null;
  var row = own === null ? ah.cfg('devswarm_gates.cg_native_default') : name;
  return { read: text.render(reads[row], { cli: args.cli, id: args.id, address: own === null ? '' : own }), act: acts[row], clears: own !== null };
}

// The inbound line for known unread mail: the mesh commands for mesh mail, and the harness's own check for native mail where the mesh
// commands cannot clear it. Mesh mail found first leaves the native count unread, so both are named then.
function cgPendingText(ctx, args) {
  var native = cgNativeRead(args), d = cgDurable(ctx), mesh = d.known && d.count > 0;
  if (!native.clears) return text.render(ah.cfg('devswarm_gates.cg_inbox_pending'), args);
  return (mesh ? text.render(ah.cfg('devswarm_gates.cg_inbox_pending'), args) : ah.cfg('devswarm_gates.cg_inbox_native_lead'))
    + text.render(ah.cfg('devswarm_gates.cg_inbox_native_clear'), native);
}

// Bind the mailbox to the session's own address when it has one. An unfinished probe means unknown.
function cgNativeOther(ctx) {
  var args = {}, own = cgMailbox();
  if (own.address !== null) args[ah.cfg('devswarm_gates.cg_probe_mailbox_arg')] = own.address;
  var orca = ah.harness.name() === ah.cfg('mesh_write.native_harness');
  if (own.address !== null && orca) {
    var inbox = ah.harness.run(ah.cfg('devswarm_gates.cg_inbox_op'), args, { timeoutMs: ah.cfgNum('devswarm_gates.cg_probe_timeout_ms') });
    var field = ah.cfg('devswarm_gates.cg_inbox_read_field');
    if (inbox && inbox.ok && !inbox.truncated) {
      if (inbox.rows.some(function (row) { return (row[field] === false || row[field] === 0) && !cgOrderCopy(row); })) {
        ctx.native = 1; // cgHasUnread only needs evidence of one unread message
        return ctx.native;
      }
      // The whole mailbox was listed when the page is shorter than the row limit the op asked for: with every row handled that is a
      // conclusive 0. A page at the limit may hide older unread mail, and a harness file that names no limit proves only an empty page.
      var limit = parseInt(ah.harness.opDefault(ah.cfg('devswarm_gates.cg_inbox_op'), ah.cfg('devswarm_gates.cg_inbox_limit_arg')), 10);
      var handled = inbox.rows.every(function (row) { return row[field] === true || cgFinite(row[field]) && row[field] !== 0 || cgOrderCopy(row); });
      if (inbox.rows.length === 0 || handled && inbox.rows.length < limit) {
        ctx.native = 0;
        return ctx.native;
      }
    }
    // a chat has no older reading to fall back to: a listing that failed or was cut short is unknown
    if (own.chat && !(inbox && inbox.ok && !inbox.truncated)) { ah.unable('devswarm-child-gate:probe_unfinished'); ctx.native = null; return null; }
  }
  if (orca) {
    // Orca's msg.count includes every peek row, even copies already handled through the mesh.
    var peek = ah.harness.run(ah.cfg('mesh_write.op_msg_peek'), args, { timeoutMs: ah.cfgNum('devswarm_gates.cg_probe_timeout_ms') });
    if (peek && peek.ok && !peek.truncated && Array.isArray(peek.rows)) {
      ctx.native = peek.rows.filter(function (row) { return !cgOrderCopy(row); }).length;
    } else { ah.unable('devswarm-child-gate:probe_unfinished'); ctx.native = null; }
    return ctx.native;
  }
  var r = ah.harness.run(ah.cfg('mesh_write.op_msg_count'), args, { timeoutMs: ah.cfgNum('devswarm_gates.cg_probe_timeout_ms') });
  var row = r.ok && !r.truncated && r.rows.length > 0 ? r.rows[0] : null;
  var c = row !== null && typeof row === 'object' ? row[ah.cfg('harness.count_field')] : null;
  var cn = typeof c === 'string' && /^\d+$/.test(c) ? parseInt(c, 10) : c;
  if (typeof cn === 'number' && isFinite(cn) && cn >= 0 && Math.floor(cn) === cn) ctx.native = cn;
  else { ah.unable('devswarm-child-gate:probe_unfinished'); ctx.native = null; }
  return ctx.native;
}

// An Orca row that mirrors a mesh order (body = cm.order_prefix, a sequence number, a newline, the order): the order itself is counted by
// the mesh inbox and the copy is never marked handled natively, so it is not unread mail of its own.
function cgOrderCopy(row) {
  var body = row && typeof row.body === 'string' ? row.body : '', prefix = ah.cfg('cm.order_prefix');
  if (!prefix || body.indexOf(prefix) !== 0) return false;
  var nl = body.indexOf('\n'), seq = nl < 0 ? '' : body.slice(prefix.length, nl);
  return /^[0-9]+$/.test(seq) && parseInt(seq, 10) > 0;
}

// How many of the native queue's pending messages the child's last pull found to be wake prompts: the wake-tick marker's field while
// the marker is fresh and known; 0 (nothing is subtracted) for a stale, absent or unknown one.
function cgNativeWake(ctx) {
  var id = cgBuilder();
  if (!dgSafeId(id)) return 0;
  var m = cgJson(ctx.home + '/' + cgDirRel() + '/' + ah.cfg('devswarm_parent.dir_wake_tick') + '/' + id + '.json');
  if (!m || typeof m !== 'object' || m.known !== true || !cgFinite(m.ts)) return 0;
  if ((ctx.now - m.ts) > ah.cfgNum('devswarm_gates.cg_wake_marker_fresh_ms')) return 0;
  var w = m[ah.cfg('mesh_write.marker_native_wake_field')];
  return cgFinite(w) && w > 0 ? w : 0;
}

// `hasUnreadParentMessages`: true, false or 'unknown'.
function cgHasUnread(ctx) {
  var d = cgDurable(ctx);
  if (d.known && d.count > 0) return true;
  if (cgSetDefault('devswarm_gates.cg_strict_setting') === false) return false;
  var n = cgNative(ctx);
  if (n === 'absent') return false;
  if (n === null) return 'unknown';
  return n > 0;
}

// `tickMarkerFreshZero`: a fresh `inbox tick` marker that found nothing, with a known count.
function cgTickFresh(ctx) {
  var id = cgBuilder();
  if (!dgSafeId(id)) return false;
  var m = cgJson(ctx.home + '/' + cgDirRel() + '/' + ah.cfg('devswarm_parent.dir_wake_tick') + '/' + id + '.json');
  if (!m || typeof m !== 'object') return false;
  if (!cgFinite(m.ts)) return false;
  if ((ctx.now - m.ts) > ah.cfgNum('devswarm_gates.cg_tick_fresh_ms')) return false;
  if (m.unreadTotal !== 0) return false;
  if (m.meshGapWithheld) return false;
  return m.known === true;
}

// A session_crons entry of the shape the host documents ({id, schedule, recurring, prompt}): an object with a string prompt and a boolean
// recurring flag. A list holding none of those (old shape, malformed entries) says nothing about the tick job.
function cgCronRecognised(c) {
  return jx.isObj(c) && typeof c[ah.cfg('devswarm_gates.cg_payload_cron_prompt_field')] === 'string'
    && typeof c[ah.cfg('devswarm_gates.cg_payload_cron_recurring_field')] === 'boolean';
}

// Whether a recognised entry is the live mailbox tick job: it repeats, has a schedule, its prompt RUNS the tick command (devswarm_gates.
// cg_cron_prompt_re, not a prompt that merely mentions it) (the payload carries no expiry).
function cgCronIsTick(ctx, c) {
  if (c[ah.cfg('devswarm_gates.cg_payload_cron_recurring_field')] !== true) return false;
  var sched = c[ah.cfg('devswarm_gates.cg_payload_cron_schedule_field')];
  if (typeof sched !== 'string' || sched.trim() === '') return false;
  if (!new RegExp(ah.cfg('devswarm_gates.cg_cron_prompt_re')).test(c[ah.cfg('devswarm_gates.cg_payload_cron_prompt_field')])) return false;
  return true;
}

// The Stop payload's cron list (Claude Code 2.1.145+, devswarm.cronFromPayload): null when the switch is off, the payload carries no list
// or the list is of a shape not recognised (the age-based check then decides), else whether one of the session's scheduled jobs is the live
// recurring mailbox tick job. An empty list is recognised: nothing is scheduled.
function cgPayloadCron(ctx) {
  if (!ah.settings.bool('devswarm_gates.sw_cron_from_payload')) return null;
  var list = ctx.p[ah.cfg('devswarm_gates.cg_payload_crons_field')];
  if (!Array.isArray(list)) return null;
  var known = list.filter(cgCronRecognised);
  if (list.length > 0 && known.length === 0) return null;
  return known.some(function (c) { return cgCronIsTick(ctx, c); });
}

// The warning for a stale sign of life of `ageMs`, with the key of the age-based text: null when the payload lists the tick job (nothing
// is missing; the stale marker alone is not evidence), the payload text when the list shows it missing, else the age-based text.
function cgCronText(ctx, textKey, ageMs, perMin) {
  var m = String(Math.round(ageMs / perMin)), listed = cgPayloadCron(ctx);
  if (listed === true) {
    waste.note(ctx.sid, 'forced_turn', ah.cfg('devswarm_gates.cg_cron_present_metric'), 0);
    return null;
  }
  ctx.cronListedMissing = listed === false;
  return text.render(ah.cfg(listed === false ? 'devswarm_gates.cg_cron_missing_payload' : textKey), { m: m }) + cgWakeLine(ctx.l);
}

// `cronMissingWarning`: the warning text, or null (not Claude, no usable id, a recent tick, too new to judge, or the payload lists the tick job).
function cgCronWarn(ctx) {
  if (!cgClaude()) return null;
  var id = cgBuilder();
  if (!dgSafeId(id)) return null;
  var warnMin = cgSetDefault('devswarm_parent.set_cron_warn'), perMin = ah.cfgNum('devswarm_role.pg_ms_per_min');
  var warnMs = warnMin * perMin, dir = ctx.home + '/' + cgDirRel() + '/';
  var marker = cgJson(dir + ah.cfg('devswarm_parent.dir_wake_tick') + '/' + id + '.json');
  var ageMs = marker && cgFinite(marker.ts) ? ctx.now - marker.ts : null;
  if (ageMs !== null) {
    if (ageMs <= warnMs) return null;
    return cgCronText(ctx, 'devswarm_gates.cg_cron_missing_tick', ageMs, perMin);
  }
  var hb = cgJson(dir + ah.cfg('devswarm_gates.cg_heartbeats_dir') + '/' + id + '.json');
  var hbAge = hb && cgFinite(hb.ts) ? ctx.now - hb.ts : null;
  if (hbAge === null || hbAge <= warnMs) return null;
  return cgCronText(ctx, 'devswarm_gates.cg_cron_missing_hb', hbAge, perMin);
}

// `recordCronMissingWarn`: one `{ts}` line appended, the file capped to its newest lines ({rel, body}, read before the budget write).
function cgCronMetric(ctx) {
  var rel = cgDirRel() + '/' + ah.cfg('devswarm_gates.cg_cron_metric_file');
  var r = cgRead(ctx, rel);
  if (r.big) ah.unable('devswarm-child-gate:cron_metric_big'); // counted as empty
  var lines = r.big ? [] : r.text === undefined ? [] : r.text.split('\n').filter(Boolean);
  lines.push(JSON.stringify({ ts: ctx.now }));
  var cap = ah.cfgNum('devswarm_gates.cg_cron_metric_cap');
  if (lines.length > cap) lines = lines.slice(lines.length - cap);
  return { rel: rel, body: lines.join('\n') + '\n' };
}

// The session key: session_id, else a hash of the transcript path, else `unknown`.
function cgSession(p) {
  var s = p.session_id;
  if (s) {
    if (typeof s !== 'string' || jx.loneSurrogate(s)) { ah.unable('devswarm-child-gate:session_shape'); s = hookProc.usv(String(s)); } // another value rendered as JavaScript renders it; a lone half becomes U+FFFD
    return s;
  }
  var tp = p.transcript_path;
  if (tp) {
    if (typeof tp !== 'string') { ah.unable('devswarm-child-gate:transcript_shape'); tp = String(tp); }
    return ah.sha1(tp).slice(0, ah.cfgNum('devswarm_gates.cg_session_hash_len'));
  }
  return ah.cfg('devswarm_gates.cg_unknown_session');
}

// The archived workspace's Stop: one block (its own stop-policy kind and budget) asking for a handover at the canonical path, then free.
// The flat-handover rewrite hint and the archived-child metrics of the Node hook are not reproduced (the metrics are reporting only).
function cgArchivedStop(ctx) {
  var path = cb.expectedHandoverPath({ cwd: ctx.p.cwd, session_id: ctx.sid });
  if (!path) path = ah.cfg('devswarm_gates.cg_archived_path_fallback');
  if (cgConsume(ctx, [ah.cfg('devswarm_gates.cg_kind_archived')], function () { return ah.cfgNum('devswarm_gates.cg_archived_cap'); }).block) {
    var ask = text.render(ah.cfg('devswarm_gates.cg_archived_ask'), { path: path });
    ctx.out = cgFrame(text.render(ah.cfg('devswarm_gates.cg_archived_block'), { ask: ask, path: path }), ctx);
  }
  return ctx;
}

function cgGate(p, root, l) {
  var ctx = { p: p, l: l, home: l.home, now: ah.clock.now(), files: Object.create(null), order: [], err: '', out: '',
    nodeRoot: dwNodeRoot(root), key: undefined, durable: undefined, native: undefined };
  if (ctx.nodeRoot === null) { ah.unable('devswarm-child-gate:no_node_root'); ctx.nodeRoot = root ? ah.path.resolveAbs(root) : ''; }
  if (!cgCorroborated(ctx)) return ctx;
  if (!jx.isObj(p)) { ah.unable('devswarm-child-gate:payload_shape'); p = ctx.p = {}; }
  ctx.sid = cgSession(p);
  ctx.stateRel = cgDirRel() + '/' + ah.cfg('devswarm_gates.cg_state_dir') + '/' + ctx.sid.replace(/[^A-Za-z0-9_.-]/g, '_') + '.json';
  var id = cgBuilder(), MAX = ah.cfgNum('devswarm_gates.cg_max_blocks');

  // an archived workspace is never forced through the heartbeat/inbox forcing: it is blocked once (its own budget) with a handover request
  if (ah.settings.bool('devswarm_prompt.archived_stop_setting') && dgSafeId(id)) {
    var desc = cgJson(cgDescPath(ctx, id)), wt = null;
    if (desc && typeof desc.worktreePath === 'string' && desc.worktreePath) wt = desc.worktreePath;
    if (!wt) {
      var c = ah.repo.context(cgCwd(ctx));
      if (c.unsure) ah.unable('devswarm-child-gate:archived_repo_context');
      else wt = c.toplevel || null;
    }
    if (wt) {
      var a = JSON.parse(ahHost.ctArchived(id, wt, ctx.sid));
      if (a.unsure) ah.unable('devswarm-child-gate:archived_unsure'); // not provably archived: the normal gate applies
      else if (a.archived) return cgArchivedStop(ctx);
    }
  }

  var state = cgReadState(ctx);
  if (p.stop_hook_active === true) {
    state.lastCheckAt = ctx.now;
    cgWriteState(ctx, state);
    return ctx;
  }

  var cronWarn = cgCronWarn(ctx), kCron = ah.cfg('devswarm_gates.cg_kind_cron');
  if (cronWarn !== null) {
    var metric = cgCronMetric(ctx);
    // CronList (the payload's cron list) already shows no inbox-tick job: the order to create it is given once per episode (cleared when
    // the job exists again), not every Stop up to the lifetime cap; the age-based text, which cannot see the list, keeps the cap
    if (cgConsume(ctx, [kCron], function () { return ctx.cronListedMissing === true ? 1 : MAX; }).block) {
      cgPut(ctx, metric.rel, metric.body);
      state.lastCheckAt = ctx.now;
      cgWriteState(ctx, state);
      ctx.out = cgFrame(cronWarn, ctx, [kCron]);
      return ctx;
    }
  } else cgClear(ctx, [kCron]);

  var prevCheckAt = state.lastCheckAt;
  state.lastCheckAt = ctx.now;
  var episodeSince = Math.max(state.lastBlockAt, prevCheckAt || (ctx.now - ah.cfgNum('devswarm_gates.cg_reset_ms')));
  var reported = cgReported(ctx, episodeSince) || cgReportedFresh(ctx);
  var diag = {};
  // past a saved handover only the DONE report is still owed: the unread mail is for the workspace that goes on (GH #1442)
  var noMail = cb.handoverTurn(p) === 'saved';
  // a known wait owes no report yet; the final DONE of a saved handover is always owed
  var excused = !reported && !noMail && !cgTickFresh(ctx) ? cgExcused(ctx) : '';
  var drop = reported ? null : cgDrop(ctx, episodeSince, diag);
  // Orca mail to the parent is a report too; asked only when nothing else satisfies the duty. An unknown answer never holds it.
  var mailUnknown = false;
  if (!reported && excused === '' && !drop && !cgTickFresh(ctx)) {
    var mail = cgOrcaMail(ctx, Math.min(episodeSince, ctx.now - ah.cfgNum('devswarm_gates.cg_report_fresh_ms')));
    if (mail === true) reported = true;
    else if (mail === null) {
      mailUnknown = true;
      ah.metric('devswarm_child_gate_fail_open', ['reason', ah.cfg('devswarm_gates.cg_fail_open_orca_mail')]);
    }
  }
  if (diag.mismatch && !state.mismatchLogged) {
    state.mismatchLogged = true;
    ctx.err += text.render(ah.cfg('devswarm_gates.cg_err_mismatch'), { sid: JSON.stringify(ctx.sid), row: JSON.stringify(diag.mismatch.row), own: JSON.stringify(diag.mismatch.own) });
    cgWriteState(ctx, state);
  }
  if (reported || drop) {
    if (noMail || !cgDurable(ctx).unknown && cgHasUnread(ctx) === false) {
      cgClear(ctx, null);
      cgWriteState(ctx, state);
      return ctx;
    }
  }
  if (cgTickFresh(ctx)) {
    if (noMail || !cgDurable(ctx).unknown && cgHasUnread(ctx) === false) {
      cgClear(ctx, null);
      cgWriteState(ctx, state);
      return ctx;
    }
  }

  var pending = noMail ? false : cgHasUnread(ctx);
  var durableUnknown = !noMail && cgDurable(ctx).unknown === true;
  var tickFresh = cgTickFresh(ctx);
  var heartbeatSatisfied = !!(reported || excused || tickFresh);
  var outboundSatisfied = !!(reported || excused || drop || tickFresh);
  var nativeOnlyUnknown = outboundSatisfied && pending === 'unknown' && !durableUnknown;
  var kReport = ah.cfg('devswarm_gates.cg_kind_report'), kInbox = ah.cfg('devswarm_gates.cg_kind_inbox'), kUnknown = ah.cfg('devswarm_gates.cg_kind_unknown');
  var kinds = (nativeOnlyUnknown || heartbeatSatisfied || mailUnknown) ? [] : [kReport];
  if (pending === true) kinds.push(kInbox);
  else if (durableUnknown || pending === 'unknown') kinds.push(kUnknown);
  if (kinds.length === 0) {
    cgClear(ctx, [kReport, kInbox, kUnknown]);
    cgWriteState(ctx, state);
    return ctx;
  }
  // a native probe that fails is said once, with or without another duty beside it: the session cannot repair the probe
  var nativeUnknown = pending === 'unknown' && !durableUnknown;
  var decision = cgConsume(ctx, kinds, function (k) { return nativeUnknown && k === kUnknown ? ah.cfgNum('devswarm_gates.cg_native_unknown_cap') : MAX; });
  if (!decision.block) {
    if (decision.persisted && !state.lifetimeCapLogged) {
      cgWriteState(ctx, Object.assign({}, state, { lifetimeCapLogged: true }));
      ctx.err += text.render(ah.cfg('devswarm_gates.cg_err_cap'), { max: String(MAX), sid: JSON.stringify(ctx.sid) });
    } else cgWriteState(ctx, state);
    return ctx;
  }
  cgWriteState(ctx, Object.assign({}, state, { lastBlockAt: ctx.now, lifetimeCapLogged: false }));

  // the headline and the body name the duties this block was consumed for, never one whose budget is spent
  var open = decision.open, mailOpen = open.indexOf(kInbox) >= 0 || open.indexOf(kUnknown) >= 0, reportOpen = open.indexOf(kReport) >= 0;
  var cli = l.cli, rid = cgResolvedId(), args = { cli: cli, id: rid };
  if (nativeUnknown) {
    var host = ah.harness.name();
    args.probe = host !== null && ah.cfg('devswarm_gates.cg_probe_harnesses').indexOf(host) < 0
      ? host : [ah.cfg('devswarm_gates.cg_probe_program')].concat(ah.cfg('devswarm_gates.cg_probe_args')).join(' ');
    var native = cgNativeRead(args);
    args.read = native.read;
    args.act = native.act;
  }
  var prefix = !mailOpen ? '' : pending === true ? cgPendingText(ctx, args)
    : durableUnknown ? text.render(ah.cfg('devswarm_gates.cg_inbox_durable_unknown'), { cli: cli, id: rid, reason: cgDurable(ctx).reason })
    : pending === 'unknown' ? text.render(ah.cfg(nativeOnlyUnknown ? 'devswarm_gates.cg_inbox_native_only' : 'devswarm_gates.cg_inbox_native_unknown'), args)
    : '';
  var wakeLine = cgWakeLine(l);
  var outbound = drop ? text.render(ah.cfg('devswarm_gates.cg_heartbeat_drop'), { drop: cgDescribeDrop(drop) })
    : text.render(ah.cfg('devswarm_gates.cg_heartbeat'), args);
  var reason = nativeOnlyUnknown ? prefix.trim() : reportOpen ? prefix + outbound + wakeLine : prefix + wakeLine;
  ctx.out = cgFrame(reason, ctx, open);
  return ctx;
}

// Apply the remaining planned writes, (a stop-policy budget is written where it is consumed).
function cgApply(ctx) {
  if (ctx.order.length) ah.commit();
  ctx.order.forEach(function (rel) { ah.state.writeAtomic(rel, ctx.files[rel]); });
  return ctx.out === '' && ctx.err === '' ? 'allow' : { exact: { code: 0, out: ctx.out, err: ctx.err } };
}

// Owner rule (#1270): a lock never deadlocks. A child whose own id the resolver cannot give (the host answered no identity) cannot run
// the heartbeat or report the gate would ask for, so the Stop fails open and is counted. The gate's own switches, skip and supervisor
// mode are read first, as dgInertForChild reads them: a gate that is off has nothing to count.
function cgSelfUnresolved() {
  var guard = ah.cfg('devswarm_gates.child_gate_guard_name');
  if (!ah.settings.bool('devswarm_gates.child_gate_setting') || ah.settings.skipped(guard)) return false;
  if (ah.env.get(ah.cfg('devswarm_gates.kill_env')) === ah.cfg('devswarm_gates.kill_env_value')) return false;
  if (ah.settings.enum('devswarm_gates.supervisor_mode') === ah.cfg('devswarm_gates.mode_off')) return false;
  return dgChild() && !dgSafeId(cgBuilder());
}

function decide(p, opts, event) {
  if (dwJudgeChild()) return 'allow';
  if (event === 'Stop' && cgSelfUnresolved()) {
    try { ah.metric('devswarm_child_gate_fail_open', ['reason', ah.cfg('devswarm_gates.cg_fail_open_self_unresolved')]); } catch (e) { /* counting never fails a hook */ }
    return 'allow';
  }
  if (dgInertForChild('devswarm_gates.child_gate_setting', ah.cfg('devswarm_gates.child_gate_guard_name'))) return 'allow';
  if (event !== 'Stop') return 'allow'; // this gate answers Stop only
  // the handover's own turn is never held for mail or a report (GH #1442); a child that finishes still owes its DONE once it is saved
  var turn = cb.handoverTurn(p);
  if (turn !== null && !(turn === 'saved' && cb.finishes(p))) return 'allow';
  var root = jx.isObj(opts) && typeof opts.plugin_root === 'string' ? opts.plugin_root : ah.env.get(ah.cfg('env.plugin_root'));
  var l = dwLaunchersNative(root, true);
  if (l === null) { ah.unable('devswarm-child-gate:no_launchers', 'abandoned'); return 'allow'; } // no usable home or plugin root: no launcher can be named
  return cgApply(cgGate(p, root, l));
}
