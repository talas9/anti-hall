// check = "devswarm-parent-inbox" (UserPromptSubmit). Mirrors hooks/devswarm-parent-inbox.js. It answers every case where Node prints and
// writes nothing (a Jev judge child, a child workspace, the integration killed or switched off, DevSwarm inactive) and, for an active
// Primary with or without a git checkout, the turn the hook would make: the communication-override reminder through the emit-dedupe store;
// the ingest-daemon fault and stale banners; the summary refresh while that daemon is not running; the mailbox-wake line over the
// workspace descriptors and the DevSwarm app database; the session-drift notice and the maintainer-notice feed; the live workspace table
// of the project's summary (archive markers and the archive gate, the app's verdict, heartbeat/transcript/verdict activity, dormant and
// idle-alive, the finish cell with the step plan, token burn and straying, the app's title, rank, pin, focus and brief markers); the
// urgent and normal unread nudges with grace, trend and the not-draining / stale-build labels; the archive recommendation with its
// cooldown and the supervisor's auto-archive record; the orphaned-mesh, stale-registry and broadcast segments; the Primary's own inbox
// with the questions it was asked (reply records, identity families, retired senders, live askers); the screenshot-sync ask and the
// app-still-open note; and the supervisor escalations parked for this Primary. What this script cannot settle exactly is decided natively
// and counted (native_unable at devswarm-parent-inbox:*, logged with its cause under devswarm_parent.defer_log_kind): a seat conflict
// still owed its repeat, a seat or identity it cannot resolve, a summary that is empty or unreadable, and a mesh answer or setting the host
// cannot give exactly add nothing that turn; the owner's held partitions, a row the supervisor's auto-archive owns, the Jev labels of the
// broadcast feed and the reader-identity correction are not applied. Keys and texts:
// small_guards.toml (devswarm_prompt.*), workspace_parent.toml, mesh_write.toml (the plan labels).
'use strict';

// ---- shared small readers ----------------------------------------------------------------------------------------------

// The text of the session id, or null (`typeof payload.session_id === 'string' && payload.session_id`).
function dpSession(p) {
  return jx.isObj(p) && typeof p.session_id === 'string' && p.session_id !== '' ? p.session_id : null;
}

// The seat-conflict marker of the session: 'none' (nothing to repeat), or 'repeat' (Node must check the seat again and rewrite it).
function dpSeatMarker(home, sid) {
  var file = home + '/' + ah.cfg('paths.base_dir') + '/' + ah.cfg('devswarm_prompt.seat_dir') + '/' + sid.replace(/[^A-Za-z0-9_-]/g, '') + '.json';
  var raw = ah.fs.readText(file);
  if (raw === null) return 'none';
  var mark;
  try { mark = JSON.parse(raw); } catch (e) { return 'none'; }
  if (!mark) return 'none';
  return Number(mark.shown) < ah.cfgNum('devswarm_prompt.seat_shown_max') ? 'repeat' : 'none';
}

// A turn this script cannot settle exactly adds nothing (an advisory, repeated on the next prompt): counted (native_unable) and logged with its cause.
function piDefer(why) {
  ah.unable('devswarm-parent-inbox:' + String(why).split(':')[0]);
  ah.log(ah.cfg('devswarm_parent.defer_log_kind'), why);
  return 'allow';
}

function piDevswarmDir(home) { return home + '/' + ah.cfg('devswarm_role.pg_devswarm_dir'); }
function piRel(rest) { return ah.cfg('devswarm_role.pg_devswarm_dir') + '/' + rest; }

// `isSafeId` of companion/lib/liveness.js.
function piSafeId(id) {
  return typeof id === 'string' && id !== '' && id !== '.' && id !== '..' && id.indexOf('..') < 0 && /^[A-Za-z0-9._-]+$/.test(id);
}

// `JSON.parse(readFileSync(p))` inside Node's try/catch: null for a file that cannot be read or does not parse; a file over the read cap
// or a parse the interpreter cannot finish counts as unreadable (counted).
function piJson(p) {
  var r = jx.read(p);
  if (r.big) { ah.unable('devswarm-parent-inbox:json_big'); return null; }
  if (r.text === undefined) return null;
  var j = jx.parse(r.text);
  if (j.unsure) { ah.unable('devswarm-parent-inbox:json_unsure'); return null; }
  return j.invalid ? null : j.v;
}

// The sorted names in a directory; null when it is not one. A directory too big to list reads as empty (counted).
function piNames(dir) {
  var n = ah.fs.readdir(dir);
  if (n === null && ah.fs.isDir(dir)) { ah.unable('devswarm-parent-inbox:listing_big'); return []; }
  return n;
}

// Whether a path exists the way `existsSync`-style probes see it: a link that dangles does not.
function piPresent(p) {
  var st = ah.fs.lstat(p);
  return !(st === null || (st.kind === 'link' && ah.fs.realpath(p) === null));
}

// A summary or descriptor field read with JavaScript truthiness as a string: a non-empty string, null for a falsy value; another type is its text (counted).
function piStrField(v) {
  if (v === undefined || v === null || v === false || v === '' || v === 0 || (typeof v === 'number' && isNaN(v))) return null;
  if (typeof v === 'string') return v;
  ah.unable('devswarm-parent-inbox:field_shape');
  return String(v);
}

function piFinite(v) { return typeof v === 'number' && isFinite(v); }

// ---- GH #1297: the stall clock's progress signals (a completed task, PR progress), commits only as the fallback --------------------

// The task signal of a child: {known, doneMs}. Its history ledger (task-lifecycle-log: <project root>/<history_dir>/<UTC date>/<session>.md,
// one row per TaskCreated / TaskCompleted) over the newest idle_order.stall_task_days UTC days: `known` when any task row is there, `doneMs`
// the newest completion (null when none). The project root is resolved as task-lifecycle-log resolves it (a submodule climbs to its superproject).
function piStallTasks(home, wtPath, now) {
  var none = { known: false, doneMs: null };
  if (!ah.settings.bool('idle_order.sw_stall_tasks')) return none;
  var root = task.sessionProjectRoot(wtPath, home);
  if (root === null) root = ho.sessionProjectRoot(wtPath);
  if (root === null) return none;
  var dir = root + '/' + ah.cfg('task_lifecycle_log.history_dir').join('/'), ext = ah.cfg('task_lifecycle_log.ledger_ext');
  var sep = ah.cfg('task_lifecycle_log.separator'), events = ah.cfg('task_lifecycle_log.events'), done = ah.cfg('idle_order.stall_task_done_event');
  var days = ah.cfgNum('idle_order.stall_task_days'), dayMs = ah.cfgNum('idle_order.stall_task_day_ms'), filesMax = ah.cfgNum('idle_order.stall_task_files_max');
  var out = { known: false, doneMs: null }, read = 0;
  for (var d = 0; d < days && read < filesMax; d++) {
    var dateDir = dir + '/' + new Date(now - d * dayMs).toISOString().slice(0, 10);
    var names = ah.fs.listDir(dateDir) || [];
    for (var i = 0; i < names.length && read < filesMax; i++) {
      if (names[i].slice(-ext.length) !== ext) continue;
      read++;
      var body = ah.fs.readText(dateDir + '/' + names[i], ah.cfgNum('script.read_max_bytes'));
      if (body === null) continue;
      body.split('\n').forEach(function (line) {
        var parts = line.slice(2).split(sep);
        if (line.slice(0, 2) !== '- ' || parts.length < 2 || events.indexOf(parts[1]) < 0) return;
        out.known = true;
        var ms = Date.parse(parts[0]);
        if (parts[1] === done && piFinite(ms) && (out.doneMs === null || ms > out.doneMs)) out.doneMs = ms;
      });
    }
  }
  return out;
}

// The GitHub realtime poller's repos (its state file, read once per call through `cache`), or null when it cannot be read.
function piGhRepos(home, cache) {
  if (cache.loaded) return cache.repos;
  cache.loaded = true;
  var files = ah.cfg('github_rt.files');
  var raw = ah.fs.readText(ah.path.join(home, ah.cfg('paths.base_dir') + '/' + ah.cfg('paths.state_dir') + '/' + files.dir + '/' + files.state), ah.cfgNum('idle_order.stall_pr_state_bytes'));
  var doc = null;
  try { doc = raw === null ? null : JSON.parse(raw); } catch (e) { doc = null; }
  cache.repos = doc !== null && typeof doc === 'object' && doc.repos !== null && typeof doc.repos === 'object' && !Array.isArray(doc.repos) ? doc.repos : null;
  return cache.repos;
}

// The PR signal of a child: {tracked, known, fp}. The poller's repos whose root is the worktree or lies inside it (a submodule checkout):
// `tracked` when one is followed, `known` when one has a pull request, `fp` the fingerprint of their pull requests (number, state, review),
// which changes when a PR is opened, gets review activity, or is merged or closed. CI results are not part of it: they follow every push.
function piStallPr(home, wtPath, cache) {
  var none = { tracked: false, known: false, fp: '' };
  if (!ah.settings.bool('idle_order.sw_stall_pr')) return none;
  var repos = piGhRepos(home, cache);
  if (repos === null) return none;
  var real = ah.fs.realpath(wtPath) || wtPath, bases = [wtPath.replace(/\/+$/, ''), real.replace(/\/+$/, '')], prs = [], tracked = false;
  Object.keys(repos).sort().forEach(function (r) {
    if (!bases.some(function (b) { return r === b || r.indexOf(b + '/') === 0; })) return;
    var repo = repos[r];
    if (repo === null || typeof repo !== 'object') return;
    tracked = true;
    var pr = repo.pr;
    if (pr !== null && typeof pr === 'object' && pr.number !== undefined && pr.number !== null) prs.push([r, pr.number, pr.state === undefined ? null : pr.state, repo.review === undefined ? null : repo.review]);
  });
  return { tracked: tracked, known: prs.length > 0, fp: prs.length > 0 ? JSON.stringify(prs) : '' };
}

// ---- the CLI path and the parked escalations --------------------------------------------------------------------------

// The CLI path the reminders name: the stable launcher when that is switched on and installed, else the plugin's own script (`preferStableLauncher`).
// null when the plugin root cannot be resolved the way Node's `__dirname` would be.
function piCli(opts, home) {
  return dwCliCmd(home);
}

// `listEscalationIntents` + `parkedEscalationSegment(home, parentId, cli)`: the supervisor's escalations parked for this Primary, or null.
function piParked(home, primaryId, cli) {
  var dir = piDevswarmDir(home) + '/' + ah.cfg('devswarm_role.pg_dir_escalation');
  var names = piNames(dir);
  if (names === null) return null;
  var mine = [];
  names.forEach(function (n) {
    if (!/\.json$/.test(n)) return;
    var it = piJson(dir + '/' + n);
    if (!it || !it.parentId || !it.row || it.delivered) return;
    if (typeof it.parentId !== 'string') { ah.unable('devswarm-parent-inbox:parent_id_shape'); return; } // another type matches no Primary id
    if (it.parentId === primaryId) mine.push(it);
  });
  if (!mine.length) return null;
  var kids = mine.map(function (i) { return typeof i.childId === 'string' ? i.childId : String(i.childId); }).sort();
  return text.render(ah.cfg('devswarm_parent.escalation_banner'), { count: mine.length, kids: kids.map(function (k) { return JSON.stringify(k); }).join(', '), parent: primaryId, cli: cli });
}

// ---- time and the numbers of the text -----------------------------------------------------------------------------------

// `formatRelative(ts, now)` of the hook: a compact age, the none-word for an unknown time; a future time reads as 0.
function piRelative(ts, now) {
  if (!piFinite(ts) || ts <= 0) return ah.cfg('devswarm_parent.relative_none');
  var delta = now - ts;
  if (delta < 0) delta = 0;
  var s = Math.floor(delta / 1000);
  if (s < 60) return s + 's';
  var m = Math.floor(s / 60);
  if (m < 60) return m + 'm';
  var h = Math.floor(m / 60);
  if (h < 24) return h + 'h';
  return Math.floor(h / 24) + 'd';
}

// `names.shortId(id)` and `names.displayName(id, name)`.
function piShortId(id) {
  var s = typeof id === 'string' ? id : String(id == null ? '' : id);
  return s.length > ah.cfgNum('devswarm_role.pg_short_id_len') ? s.slice(0, ah.cfgNum('devswarm_role.pg_short_id_len')) : s;
}
function piDisplayName(id, name) {
  if (typeof name === 'string' && name) return name + ' (' + piShortId(id) + ')';
  return String(id == null ? '' : id);
}
// `names.readName(home, id)`: the cached title of a workspace, or null.
function piReadName(home, id) {
  if (!piSafeId(id)) return null;
  var v = piJson(piDevswarmDir(home) + '/' + ah.cfg('devswarm_role.pg_dir_names') + '/' + id + '.json');
  return v !== null && typeof v === 'object' && typeof v.name === 'string' && v.name ? v.name : null;
}

function piTruncate(s, max) {
  var str = String(s == null ? '' : s);
  var limit = max || ah.cfgNum('devswarm_parent.title_max');
  return str.length > limit ? str.slice(0, limit) + '…' : str;
}

// A setting the hook reads: its value along the settings chain (the shipped default when nothing sets it).
function piSetDefault(key) { return typeof ah.cfg(key).default === 'boolean' ? ah.settings.bool(key) : ah.settings.num(key); }

// ---- labels, the finish cell and the markers ---------------------------------------------------------------------------

function piLabel(name) { return ah.cfg('devswarm_parent.labels')[name]; }

// Explicit completion/hold facts take precedence; app closure alone never excuses an unread backlog.
function piRowParked(ctx, id, wt, sid, entry, app, unread, metaOnly) {
  if (!ah.settings.bool('devswarm_parent.sw_parked')) return false;
  var sources = ah.cfg('devswarm_parent.parked_sources');
  if (sources.indexOf('done') >= 0 && entry && (entry.archive_ready === true || (entry.gates && entry.gates.done === true))) return true;
  if (sources.indexOf('held') >= 0 && ah.settings.str('devswarm_parent.set_held').split(',').map(function (v) { return v.trim(); }).indexOf(id) >= 0) return true;
  if (metaOnly) return false; // enrichment skipped: only the done/held proofs above are free; the rest read transcripts
  var alive = !!(sid && ah.mesh.sessionAlive(sid));
  var b = wt && sid ? ah.mesh.childBusy(id, wt, sid, ctx.now, ah.cfg('devswarm_role.pg_set_busy_fresh').default * ah.cfgNum('devswarm_role.pg_ms_per_min')) : null;
  if (b && b.waiting === true) {
    if (sources.indexOf('waiting') < 0 || !alive) return false;
    // Use the same source path as childBusy. A wait expires when its transcript has not moved within the configured window.
    var encoded = wt.split('').map(function (c) { return ah.cfg('devswarm_sup.lv_encode_chars').indexOf(c) >= 0 ? ah.cfg('devswarm_sup.lv_encode_to') : c; }).join('');
    var file = (ctx.home || spawn.osHome()) + '/' + ah.cfg('mesh_write.claude_dir') + '/' + ah.cfg('devswarm_sup.lv_projects_dir') + '/' + encoded + '/' + sid + ah.cfg('devswarm_sup.lv_transcript_ext');
    var ts = ah.fs.mtimeMs(file);
    return piFinite(ts) && ts > 0 && ts <= ctx.now && ctx.now - ts < ah.settings.num('devswarm_parent.parked_max_wait_min') * ah.cfgNum('devswarm_role.pg_ms_per_min');
  }
  // Explicit null means the roster could not validate its count; do not erase that unknown.
  if (unread === undefined) unread = entry && (entry.directUnread !== undefined ? entry.directUnread : entry.unread);
  return sources.indexOf('app_closed') >= 0 && !!(app && app.active === false && app.archived === false)
    && piFinite(unread) && unread === 0 && (!sid || (b && b.seen === true && b.busy === false && !b.unsure));
}

// `displayStatus(archiveReady, status, activityTs, now, dormant, notDraining, idleAlive)`.
function piDisplayStatus(archiveReady, status, activityTs, now, dormant, notDraining, idleAlive, idleMs) {
  if (status === 'escalated' && !idleAlive) return piLabel('escalated');
  if ((status === 'stale' || status === 'nudged') && !idleAlive) return piLabel('stale');
  if (notDraining) return piLabel('not_draining');
  if (archiveReady) return piLabel('archive_ready');
  if (idleAlive) return piLabel('idle_alive');
  if (dormant) return piLabel('dormant');
  if (piFinite(activityTs) && piFinite(now) && (now - activityTs) >= idleMs) return piLabel('idle');
  return piLabel('active');
}

// `doneStateLabel(summary, id, heartbeat)`.
function piDoneState(entry, heartbeat) {
  var gates = entry && entry.gates && typeof entry.gates === 'object' ? entry.gates : {};
  var doneReported = !!(entry && (gates.done === true || entry.archive_ready === true));
  if (doneReported) {
    if (entry && entry.mergedVerified === true) return ah.cfg('devswarm_parent.done_merged');
    if (entry && entry.mergedVerified === false) return ah.cfg('devswarm_parent.done_not_merged');
    return ah.cfg('devswarm_parent.done_unverified');
  }
  var pct = heartbeat && piFinite(heartbeat.progress_pct) ? heartbeat.progress_pct : null;
  return pct !== null ? text.render(ah.cfg('devswarm_parent.working_pct'), { pct: pct }) : ah.cfg('devswarm_parent.working');
}

// `riskMarker(r)`.
function piRisk(r) {
  var parts = [];
  if (r.noUpstream) parts.push(ah.cfg('devswarm_parent.risk_local_only'));
  else if (piFinite(r.unpushed) && r.unpushed > 0) parts.push(text.render(ah.cfg('devswarm_parent.risk_unpushed'), { n: r.unpushed }));
  if (r.label === piLabel('archive_ready').label && r.mergedVerified !== true) parts.push(ah.cfg('devswarm_parent.risk_merged_unverified'));
  return parts.length ? ' ' + parts.join(', ') : '';
}

// `appRowMarkers(ws, brief, focused)`.
function piAppMarks(ws, brief, focused) {
  var parts = [];
  if (ws && ws.isPinned) parts.push(ah.cfg('devswarm_parent.mark_pinned'));
  if (focused) parts.push(ah.cfg('devswarm_parent.mark_on_screen'));
  if (brief === ah.cfg('devswarm_parent.brief_not_delivered')) parts.push(ah.cfg('devswarm_parent.mark_brief_not_delivered'));
  if (brief === ah.cfg('devswarm_parent.brief_withheld')) parts.push(ah.cfg('devswarm_parent.mark_brief_withheld'));
  return parts.length ? ' [' + parts.join(', ') + ']' : '';
}

// `buildWorkspaceTable(rows, now, capped, hidden, hiddenRows, archivedHidden)`.
function piTable(rows, now, capped, hidden, hiddenRows, archivedHidden, maxRows) {
  var lines = [ah.cfg('devswarm_parent.table_head')];
  rows.forEach(function (r) {
    var workspaceCol = piDisplayName(r.id, r.wsName).replace(/\|/g, '\\|') + piRisk(r) + (r.appMarks || '');
    lines.push(text.render(ah.cfg('devswarm_parent.table_row'), { workspace: workspaceCol, label: r.label, finish: r.finish, unread: r.unread, last: piRelative(r.lastActivityTs, now) }));
  });
  if (rows.some(function (r) { return r.label === piLabel('dormant').label; })) lines.push(ah.cfg('devswarm_parent.legend_dormant'));
  if (rows.some(function (r) { return r.label === piLabel('not_draining').label; })) lines.push(ah.cfg('devswarm_parent.legend_not_draining'));
  if (capped) {
    var overflow = text.render(ah.cfg('devswarm_parent.overflow'), { hidden: hidden, max: maxRows });
    if (Array.isArray(hiddenRows) && hiddenRows.length) {
      var named = ah.cfgNum('devswarm_parent.overflow_named_max');
      var ids = hiddenRows.slice(0, named).map(function (r) { return piShortId(r.id); });
      overflow += text.render(ah.cfg('devswarm_parent.overflow_ids'), { ids: ids.join(', ') + (hiddenRows.length > named ? ah.cfg('devswarm_parent.overflow_ids_more') : '') });
    }
    lines.push(overflow);
  }
  if (piFinite(archivedHidden) && archivedHidden > 0) lines.push(text.render(ah.cfg('devswarm_parent.archived_hidden'), { n: archivedHidden }));
  return lines.join('\n');
}

// `normalizeTableAges`: the volatile cells of a table row are dropped before the text is hashed.
function piNormTable(t) {
  // the dormant legend appears with an activity-only label, so it is dropped with the label
  return String(t).split('\n').filter(function (l) { return l !== ah.cfg('devswarm_parent.legend_dormant'); }).map(function (l) {
    return /^\|.*\|\s*$/.test(l)
      ? l.replace(/\|[^|]*\|\s*$/, '| |').replace(/\|\s*\d+\s*\|\s*\|\s*$/, '| | |').replace(/ · \d+[mhd](?= · (?:progress|no progress))/g, '').replace(/ · progress \d+[mhd] ago/g, '')
        .replace(/ · [\d.]+[kM]? tok\b/g, '')
        .replace(new RegExp(ah.cfg('devswarm_parent.re_table_activity_label')), '$1' + ah.cfg('devswarm_parent.table_activity_token') + '$2')
      : l;
  }).join('\n');
}

// GH: a child that ran `inbox read` after its oldest unread mail arrived, within devswarm_parent.read_seen_window_ms, read the backlog but has not
// acked it: the cursor only moves when it acks the read receipt, so the mail stays unread. This is the child's fault to fix (it must run the ack), so
// the row stays flagged and is relabelled with the receipt to ack; it is NOT treated as draining. A child that re-reads in a loop makes a fresh receipt
// each time and stays flagged. Returns the id of the newest UNACKED receipt among the newest devswarm_parent.read_seen_scan of `id` (the file name
// sorts by time) created at or after `oldestTs`, inside the window, that delivered at least one row; null for none.
function piReadUnacked(home, id, oldestTs, now) {
  if (!piSafeId(id)) return null;
  var dir = piDevswarmDir(home) + '/' + ah.cfg('mesh_write.dir_read_receipts') + '/' + id;
  var names = piNames(dir);
  if (names === null || !names.length) return null;
  names = names.filter(function (n) { return /\.json$/.test(n); }).sort().reverse().slice(0, ah.cfgNum('devswarm_parent.read_seen_scan'));
  var floor = Math.max(oldestTs, now - ah.cfgNum('devswarm_parent.read_seen_window_ms'));
  for (var i = 0; i < names.length; i++) {
    var r = piJson(dir + '/' + names[i]);
    if (!r || !piFinite(r.createdAt) || r.createdAt < floor || !Array.isArray(r.ops) || (r.ackedAt !== null && r.ackedAt !== undefined)) continue;
    for (var j = 0; j < r.ops.length; j++) {
      if (r.ops[j] && piFinite(r.ops[j].delivered) && r.ops[j].delivered > 0) {
        ah.metric('devswarm_unread_read_seen', ['reason', 'receipt']);
        return typeof r.receiptId === 'string' && r.receiptId !== '' ? r.receiptId : names[i].replace(/\.json$/, '');
      }
    }
  }
  return null;
}

// `normalizeInboxVolatile`: the oldest age and the trend of the nudge are dropped before the text is hashed.
function piNormInbox(t) {
  return String(t).replace(/, oldest (?:—|\d+[smhd])/g, '').replace(/, (?:rising|flat|falling)\)/g, ')');
}

// ---- the acceptance log and the unread trend ----------------------------------------------------------------------------

// `lastInjectedUnread(home, id)`: the unread count of `id` in the newest 'inject' line of the log, or null.
function piLastInjected(home, id) {
  var p = piDevswarmDir(home) + '/' + ah.cfg('devswarm_parent.file_log');
  var size = ah.fs.size(p);
  if (size === null || size === 0 || size > ah.cfgNum('devswarm_parent.trend_log_max_bytes')) return null;
  var raw = ah.fs.readText(p, size);
  if (raw === null) { ah.unable('devswarm-parent-inbox:trend_log'); return null; }
  var lines = raw.split('\n');
  for (var i = lines.length - 1; i >= 0; i--) {
    var line = lines[i];
    if (!line) continue;
    var rec;
    try { rec = JSON.parse(line); } catch (e) { continue; }
    if (!rec || rec.event !== 'inject' || !Array.isArray(rec.workspaces)) continue;
    var w = null;
    for (var j = 0; j < rec.workspaces.length; j++) if (rec.workspaces[j] && rec.workspaces[j].id === id) { w = rec.workspaces[j]; break; }
    if (w && piFinite(w.unread)) return w.unread;
  }
  return null;
}

function piTrend(home, id, curr) {
  var prev = piLastInjected(home, id);
  if (!piFinite(prev)) return null;
  if (curr > prev) return ah.cfg('devswarm_parent.rising');
  if (curr < prev) return ah.cfg('devswarm_parent.falling');
  return ah.cfg('devswarm_parent.flat');
}

// ---- the nudge segments -------------------------------------------------------------------------------------------------

function piStuck(status) { return !!status && ah.cfg('devswarm_parent.stuck_statuses').indexOf(status) >= 0; }
function piHigh(u) { return ah.cfg('devswarm_parent.high_urgencies').indexOf(u) >= 0; }

// `tierOf(w)`.
function piTier(w) {
  if (!(w.unread > 0)) return 'normal';
  if (piHigh(w.urgencyMax)) return 'urgent';
  if (piStuck(w.status)) return 'normal';
  if (w.urgencyMax === ah.cfg('devswarm_parent.low_urgency')) return 'low';
  return 'normal';
}

// GH #1013 item 7: the exact command a child that read its backlog must run to ack it, and how often it is spoken. The read keeps the boundary it
// delivered (`ackThrough`) for the child; the nag names `inbox ack <id> --through <that token>` instead of a receipt verb. Shown once per receipt
// within devswarm_parent.ack_nag_window_ms: later turns say the command was already given (a constant text, so the dedupe holds it), until the window
// ends or a newer receipt is made. Without a kept boundary the older receipt wording stays.
var piAckWrites = [];
function piAckThrough(home, id) {
  var j = piJson(piDevswarmDir(home) + '/' + ah.cfg('mesh_wake.dir_ack_through') + '/' + id + ah.cfg('mesh_write.json_suffix'));
  var t = j && typeof j[ah.cfg('mesh_wake.key_ack_through')] === 'string' ? j[ah.cfg('mesh_wake.key_ack_through')] : '';
  return t !== '' && ah.re.test(ah.cfg('devswarm_parent.ack_through_safe_re'), '', t) ? t : '';
}
function piAckPart(w, cli, home, now) {
  var through = piAckThrough(home, w.id);
  if (through === '') return text.render(ah.cfg('devswarm_parent.part_read_not_acked'), { cli: cli, id: w.id, rid: w.readUnacked });
  var rel = piRel(ah.cfg('devswarm_parent.dir_ack_nag_seen') + '/' + w.id + '.json'), raw = ah.state.readText(rel), rec = null;
  if (raw !== null) { try { rec = JSON.parse(raw); } catch (e) { rec = null; } }
  if (rec && rec.receipt === w.readUnacked && piFinite(rec.at) && now - rec.at >= 0 && now - rec.at < ah.cfgNum('devswarm_parent.ack_nag_window_ms')) {
    ah.metric('devswarm_unread_read_seen', ['reason', 'ack_suppressed']);
    return ah.cfg('devswarm_parent.part_read_not_acked_seen');
  }
  if (!piAckWrites.some(function (x) { return x.rel === rel; })) piAckWrites.push({ rel: rel, rec: { receipt: w.readUnacked, at: now } });
  ah.metric('devswarm_unread_read_seen', ['reason', 'ack_shown']);
  return text.render(ah.cfg('devswarm_parent.part_read_not_acked_through'), { cli: cli, id: w.id, through: through });
}

// `buildUnreadSegment(list, home)`.
function piUnreadSegment(list, home, cli, now) {
  var parkedRows = list.filter(function (w) { return w.parked; });
  var liveRows = list.filter(function (w) { return !w.parked; });
  if (parkedRows.length && liveRows.length) return piUnreadSegment(parkedRows, home, cli, now) + ah.cfg('devswarm_parent.parked_segment_joiner') + piUnreadSegment(liveRows, home, cli, now);
  var max = ah.cfgNum('devswarm_parent.max_listed');
  var shown = list.slice(0, max).map(function (w) {
    var title = piTruncate(piDisplayName(w.id, w.wsName));
    var parts = [];
    if (w.unread > 0) parts.push(text.render(ah.cfg('devswarm_parent.part_unread'), { n: w.unread }));
    if (piStuck(w.status)) parts.push(w.status);
    if (w.staleAntiHallMessage) parts.push(w.staleAntiHallMessage);
    else if (w.readUnacked) parts.push(piAckPart(w, cli, home, now));
    else if (w.notDraining) parts.push(ah.cfg('devswarm_parent.part_not_draining'));
    if (piFinite(w.oldestUnreadTs)) parts.push(text.render(ah.cfg('devswarm_parent.part_oldest'), { age: piRelative(w.oldestUnreadTs, now) }));
    var trend = piTrend(home, w.id, w.unread);
    if (trend) parts.push(trend);
    return parts.length ? text.render(ah.cfg('devswarm_parent.unread_title_parts'), { title: title, parts: parts.join(ah.cfg('devswarm_parent.part_joiner')) }) : title;
  });
  var extra = list.length > max ? text.render(ah.cfg('devswarm_parent.unread_extra'), { n: list.length - max }) : '';
  var anyUnread = list.some(function (w) { return w.unread > 0; });
  var body = text.render(ah.cfg('devswarm_parent.unread_head'), { count: list.length, shown: shown.join(ah.cfg('devswarm_parent.shown_joiner')), extra: extra });
  if (list.some(function (w) { return w.parked; })) body += ah.cfg('devswarm_parent.parked_unread_body');
  else {
    var allUnacked = anyUnread && list.every(function (w) { return !(w.unread > 0) || !!w.readUnacked; }); // every unread backlog was read, none acked: the child's fix, not a poke
    body += allUnacked ? ah.cfg('devswarm_parent.unread_body_read_unacked') : anyUnread ? text.render(ah.cfg('devswarm_parent.unread_body_drain'), { cli: cli }) : ah.cfg('devswarm_parent.unread_body_read');
    body += ah.cfg('devswarm_parent.unread_tail');
  }
  return body;
}

// `buildUrgentUnreadSegment(list, home)`.
function piUrgentSegment(list, home, cli) {
  var parkedRows = list.filter(function (w) { return w.parked; });
  var liveRows = list.filter(function (w) { return !w.parked; });
  if (parkedRows.length && liveRows.length) return piUrgentSegment(parkedRows, home, cli) + ah.cfg('devswarm_parent.parked_segment_joiner') + piUrgentSegment(liveRows, home, cli);
  var max = ah.cfgNum('devswarm_parent.max_listed');
  var shown = list.slice(0, max).map(function (w) {
    var parts = [text.render(ah.cfg('devswarm_parent.part_unread'), { n: w.unread })];
    if (piStuck(w.status)) parts.push(w.status);
    if (w.staleAntiHallMessage) parts.push(w.staleAntiHallMessage);
    else if (w.readUnacked) parts.push(piAckPart(w, cli, home, ah.clock.now()));
    else if (w.notDraining) parts.push(ah.cfg('devswarm_parent.part_not_draining'));
    var trend = piTrend(home, w.id, w.unread);
    if (trend) parts.push(trend);
    return text.render(ah.cfg('devswarm_parent.urgent_part'), { id: w.id, parts: parts.join(ah.cfg('devswarm_parent.part_joiner')) });
  });
  var extra = list.length > max ? text.render(ah.cfg('devswarm_parent.unread_extra'), { n: list.length - max }) : '';
  var urgentKey = list.some(function (w) { return w.parked; }) ? 'devswarm_parent.parked_urgent_head' : list.every(function (w) { return !!w.readUnacked; }) ? 'devswarm_parent.urgent_head_read_unacked' : 'devswarm_parent.urgent_head';
  return text.render(ah.cfg(urgentKey), { count: list.length, shown: shown.join(ah.cfg('devswarm_parent.shown_joiner')), extra: extra, cli: cli });
}

// `buildArchiveSegment(ids)`.
function piArchiveSegment(ids, cli) {
  var max = ah.cfgNum('devswarm_parent.max_listed');
  var extra = ids.length > max ? text.render(ah.cfg('devswarm_parent.archive_extra'), { n: ids.length - max }) : '';
  return text.render(ah.cfg('devswarm_parent.archive_head'), { shown: ids.slice(0, max).join(ah.cfg('devswarm_parent.archive_ids_joiner')), extra: extra, cli: cli });
}

// ---- the ingest-daemon banner -------------------------------------------------------------------------------------------

// `normalizeStaleBanner` / `normalizeMonitorFaultBanner`: the age is bucketed (or masked) before the text is hashed, so a banner that only grew older is a repeat.
function piNormStale(t) {
  return String(t).replace(/last alive (—|\d+)([smhd]?) ago/, function (m, n, u) {
    var tier = 'unknown';
    if (u) {
      var v = Number(n);
      if (u === 's' || (u === 'm' && v < 15)) tier = 't0';
      else if (u === 'm') tier = 't1';
      else if (u === 'h') tier = v < 6 ? 't2' : 't3';
      else tier = 't4';
    }
    return 'last alive ' + tier + ' ago';
  });
}
function piNormFault(t) {
  return String(t).replace(/(—|\d+[smhd]?) ago/g, 'N ago').replace(/\d+x in a row/g, 'Nx in a row');
}

// `formatRelative(ts, now)` of companion/lib/ingest-health.js.
function piIngestRelative(ts, now) {
  if (typeof ts !== 'number' || !isFinite(ts) || ts <= 0) return ah.cfg('devswarm_prompt.relative_none');
  var secs = Math.floor(Math.max(0, now - ts) / 1000);
  if (secs < 60) return secs + 's';
  var mins = Math.floor(secs / 60);
  if (mins < 60) return mins + 'm';
  var hours = Math.floor(mins / 60);
  return hours < 24 ? hours + 'h' : Math.floor(hours / 24) + 'd';
}

// `launchdDisabledLabel(repoKey)`: the label of this project's ingest job when launchd lists it disabled (macOS only; never under a test).
function piDisabledLabel(key) {
  if (ahHost.platform() !== ah.cfg('devswarm_prompt.launchd_platform') || !key) return null;
  var marks = ah.cfg('devswarm_prompt.test_markers');
  for (var i = 0; i < marks.length; i++) if (ah.env.get(marks[i])) return null;
  var r = ah.exec('launchctl', ah.cfg('devswarm_prompt.launchctl_args').map(function (a) { return a.replace('{uid}', String(ah.uid())); }), { timeoutMs: ah.cfgNum('devswarm_prompt.launchctl_timeout_ms') });
  if (r === null || r.status !== 0 || r.truncated) return null;
  var label = ah.cfg('devswarm_prompt.launchd_label_prefix') + key;
  var esc = label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  return new RegExp('"' + esc + '"\\s*=>\\s*(?:disabled|true)\\b').test(r.stdout) ? label : null;
}

// The ingest-daemon banner state of this turn, as the hook's two `*BannerOnce` calls leave it: the dedupe records to consult (`fault`, `stale`)
// and the keys to forget. A hand-over in progress (a fresh heartbeat of a live lock) says nothing.
function piIngest(h, key, now, sid, tp) {
  var res = { fault: null, stale: null, forgetFault: false, forgetStale: false };
  var base = { sessionId: sid, transcriptPath: tp, keepaliveTurns: ah.cfgNum('devswarm_prompt.banner_keepalive') };
  if (h.status === 'failed') {
    var f = h.fault, what;
    var rel = function (t) { return piIngestRelative(t, now); };
    if (f.noOkSinceStart) what = text.render(ah.cfg('devswarm_prompt.fault_no_ok'), { rel: rel(f.startedAtMs) });
    else if (f.okStale) what = text.render(ah.cfg('devswarm_prompt.fault_ok_stale'), { rel: rel(f.lastOkMs) });
    else what = text.render(ah.cfg('devswarm_prompt.fault_failing'), { n: typeof f.consecutive === 'number' && isFinite(f.consecutive) ? f.consecutive : '?' });
    var err = f.error ? text.render(ah.cfg('devswarm_prompt.fault_error'), { error: String(f.error).slice(0, ah.cfgNum('devswarm_prompt.fault_error_max')) }) : '';
    var o = Object.assign({}, base, { key: ah.cfg('devswarm_prompt.fault_key'), normalize: piNormFault });
    o.content = text.render(ah.cfg(f.code ? 'devswarm_prompt.fault_config' : 'devswarm_prompt.fault_banner'), { beat: rel(f.heartbeatTs), what: what, err: err, code: f.code || '' });
    res.fault = o;
    return res;
  }
  res.forgetFault = true;
  if (h.status !== 'stale') { res.forgetStale = true; return res; }
  var beatTs = typeof h.beatTs === 'number' && isFinite(h.beatTs) ? h.beatTs : null;
  if (beatTs !== null && now - beatTs < ah.cfgNum('devswarm_prompt.banner_grace_ms') && h.liveLock) return res;
  var label = piDisabledLabel(key);
  var tail = label ? text.render(ah.cfg('devswarm_prompt.stale_disabled'), { label: label, uid: String(ah.uid()) }) : ah.cfg('devswarm_prompt.stale_doctor');
  var s = Object.assign({}, base, { key: ah.cfg('devswarm_prompt.stale_key'), normalize: piNormStale });
  s.content = text.render(ah.cfg('devswarm_prompt.stale_banner'), { age: piIngestRelative(beatTs, now), tail: tail });
  res.stale = s;
  return res;
}

// `emit-dedupe.forget`: drop the record of a block that is no longer announced, so its next occurrence is a new episode.
function piForget(sid, key) {
  if (sid === null || dedupe.disabled()) return;
  var rel = dedupe.stateRel(sid), state = dedupe.readState(rel);
  if (!Object.prototype.hasOwnProperty.call(state, key)) return;
  delete state[key];
  ah.state.writeAtomic(rel, JSON.stringify(state));
}

// ---- the roster of the project's summary ----------------------------------------------------------------------------------

// A summary's text as the hook reads it: {absent: true}, {summary} or the cause of a deferral (anything the hook would log, or a shape it
// would read otherwise).
function piParseSummary(raw) {
  var t = raw.trim();
  if (t === '') return { cause: 'summary-empty' };
  var j = jx.parse(t);
  if (j.unsure) return { cause: 'summary-unsure' };
  if (j.invalid) return { cause: 'summary-invalid' };
  if (j.v === null || typeof j.v !== 'object') return { absent: true }; // a scalar reads as no summary
  if (Array.isArray(j.v)) return { cause: 'summary-shape' }; // a list is an object of its own: Node's
  return { summary: j.v };
}

// The project's summary file.
function piReadSummary(home, key) {
  var p = piDevswarmDir(home) + '/' + ah.cfg('devswarm_role.pg_dir_summaries') + '/' + key + '.json';
  if (!piPresent(p)) return { absent: true };
  var r = jx.read(p);
  if (r.big) return { cause: 'summary-big' };
  if (r.text === undefined) return { cause: 'summary-unreadable' };
  return piParseSummary(r.text);
}

// Closed-only eligibility without piRow's transcript-based supersession enrichment.
// Preserve #508's archive proof (host_parentinbox::archived_closed) using marker/descriptor metadata only.
function piClosedRow(ctx, id, wt, app) {
  var marker = JSON.parse(ahHost.piMarker(id, wt, null));
  var st = { marker: marker.archived === true, app: app.archived === true, closed: false, ignored: ahHost.piIgnored(id) };
  if (!ah.settings.bool('devswarm_parent.sw_skip_archived')) return st;
  if (st.app) { st.closed = true; st.why = 'app'; return st; }
  if (!st.marker) return st;
  var root = piDevswarmDir(ctx.home), file = id + '.json';
  var mp = root + '/' + ah.cfg('mesh_write.dir_archived') + '/' + file;
  var dp = root + '/' + ah.cfg('mesh_write.dir_workspaces') + '/' + file;
  var m = piJson(mp), r = jx.read(dp), desc;
  st.why = 'session_unknown';
  if (r.text === undefined) {
    if (ah.fs.lstat(dp) === null) { st.closed = true; st.why = 'marker'; }
    return st;
  }
  if (r.big) return st;
  var parsed = jx.parse(r.text);
  if (parsed.unsure || parsed.invalid) return st;
  desc = parsed.v;
  if (!jx.isObj(desc)) { st.closed = true; st.why = 'marker'; return st; }
  var field = ah.cfg('mesh_write.field_session_id');
  function sid(v) { return v === undefined || v === null || String(v) === '' ? null : String(v); }
  var ms = sid(m && m[field]), ds = sid(desc[field]);
  if (ms !== null && ms === ds) { st.closed = true; st.why = 'marker'; }
  else if (ms === null && ds === null) {
    var mt = ah.fs.mtimeMs(mp), dt = ah.fs.mtimeMs(dp);
    st.closed = piFinite(mt) && piFinite(dt) && dt <= mt;
    st.why = st.closed ? 'marker' : 'descriptor_newer';
  }
  return st;
}

// ownReader counts one partition. Cap each summary before folding so genuine sibling mail survives.
function piLiveCeiling(key, id, entry, unread, now) {
  if (!key || unread <= 0 || !ah.settings.bool('devswarm_role.pg_sw_shared_count')) return unread;
  var live = ah.mesh.ownReader(key, id, piStrField(entry.inboxPath), piStrField(entry.cursorPath), true, now);
  if (live && live.reader === true && live.state === 'ok' && piFinite(live.shared) && live.shared >= 0) return Math.min(unread, live.shared);
  return unread;
}

// What the Node hook would do with the summary's rows, decided without a write: the rows, the nudges and the archive recommendations,
// or the cause of a deferral. `ctx`: {home, key, top, primaryId, now, sid}.
function piRoster(ctx, summary) {
  var home = ctx.home, key = ctx.key, now = ctx.now;
  var ws = summary.workspaces;
  if (Array.isArray(ws)) { ah.unable('devswarm-parent-inbox:workspaces_array'); ws = null; }
  var summaryWorkspaces = ws !== null && typeof ws === 'object' ? ws : {};
  var ids = Object.keys(summaryWorkspaces);
  var out = { rows: [], attention: [], archiveList: [], idleCands: [], idleKeep: [], stallCands: [], stallKeep: [], stallSince: {}, flagCands: [], stallSinceRel: null, ownExtra: 0, ownExtraSig: [], ownExtraUrgency: null, deferral: null, snapUnreadable: false };
  var prevSince = {}, ghCache = { loaded: false, repos: null };
  if (idleOrder.stallEnabled() && ctx.key) { out.stallSinceRel = idleOrder.rel(ah.cfg('idle_order.kind_since'), ctx.key); prevSince = idleOrder.read(out.stallSinceRel); }
  // the DevSwarm app's database, read once
  var focusEnv = ah.env.get(ah.cfg('devswarm_parent.env_focus_ms'));
  var focusRaw = Number(focusEnv === null ? undefined : focusEnv); // Number(undefined) is NaN, Number(null) would be 0
  var windowMs = isFinite(focusRaw) && focusRaw >= 0 ? focusRaw : ah.cfgNum('devswarm_parent.focus_default_ms');
  var snapInfo = JSON.parse(ahHost.piSnap(windowMs, now));
  if (snapInfo.unsure) { ah.unable('devswarm-parent-inbox:app_snapshot'); snapInfo = { unsure: false, readable: false, file: false, focused: null }; } // the app database cannot be read: no focus or app facts
  var focusedId = windowMs > 0 && snapInfo.focused ? snapInfo.focused : null;
  out.snapUnreadable = snapInfo.file && !snapInfo.readable;
  function appWs(id, wt) {
    if (!snapInfo.readable) return null;
    var r = JSON.parse(ahHost.piWs(id, wt, now));
    if (r !== null && r.unsure) { ah.unable('devswarm-parent-inbox:app_workspace'); return null; }
    return r;
  }
  // #743: only explicit app closure with no live session can skip enrichment. Missing app facts stay unknown.
  // Cache the snapshot rows so the liveness preflight does not add a second per-child app lookup.
  var appRows = Object.create(null);
  var enrich = !ah.settings.bool('devswarm_parent.skip_closed_enrichment');
  if (!enrich) {
    enrich = ids.some(function (id) {
      if (!piSafeId(id) || id === ctx.primaryId) return false;
      var entry = summaryWorkspaces[id];
      if (!jx.isObj(entry)) return true;
      var row = appWs(id, piStrField(entry.worktreePath));
      appRows[id] = row;
      return !row || (row.archived !== true && row.active !== false)
        || !!(entry.sessionId && ah.mesh.sessionAlive(piStrField(entry.sessionId)));
    });
  }
  out.closedRows = enrich ? null : appRows;
  var graceMs = piSetDefault('devswarm_parent.set_grace') * 1000;
  var renagMs = piSetDefault('devswarm_parent.set_renag') * ah.cfgNum('devswarm_parent.ms_per_hour');
  var ignoreV = piJson(piDevswarmDir(home) + '/' + ah.cfg('devswarm_role.pg_ignore_file'));
  var ignoreIds = {};
  if (jx.isObj(ignoreV) && Array.isArray(ignoreV.ids)) ignoreV.ids.forEach(function (x) { if (typeof x === 'string' && x !== '') ignoreIds[x] = true; });
  var present = ids.filter(function (i) { return true; });
  // the ghost rows: a `primary-<hash>` label whose canonical row is also in the summary is that workspace, shown once under it
  var ghostFoldTo = {}, foldedUnread = {}, foldedSig = {};
  ids.forEach(function (id) {
    if (!piSafeId(id) || id === ctx.primaryId || !jx.re('devswarm_cli.rr_ghost_label_re').test(id)) return;
    var entry = summaryWorkspaces[id];
    if (!entry || typeof entry !== 'object') return;
    var wt = entry.worktreePath ? piStrField(entry.worktreePath) : null;
    var w = wt ? appWs(null, wt) : null;
    var appBuilderId = w && w.builderType !== ah.cfg('devswarm_sup.as_primary_type') ? w.id : null;
    var f = JSON.parse(ahHost.piFold(id, JSON.stringify(present), appBuilderId, key, now));
    if (f.unsure) { ah.unable('devswarm-parent-inbox:ghost_fold'); return; }
    if (!f.to) return;
    ghostFoldTo[id] = f.to;
    var gu = piFinite(entry.directUnread) ? entry.directUnread : (piFinite(entry.unread) ? entry.unread : 0);
    gu = piLiveCeiling(key, id, entry, gu, now);
    if (gu > 0) { foldedUnread[f.to] = (foldedUnread[f.to] || 0) + gu; (foldedSig[f.to] = foldedSig[f.to] || []).push([id, entry.cursor, entry.total, gu]); } // the folded row's cursor..total names which mail it is
  });
  for (var n = 0; n < ids.length; n++) {
    var id = ids[n];
    if (!piSafeId(id)) continue;
    if (id === ctx.primaryId) continue; // the Primary's own entry is surfaced through the own-unread path
    var entry = summaryWorkspaces[id];
    if (!entry || typeof entry !== 'object') continue;
    if (Object.prototype.hasOwnProperty.call(ghostFoldTo, id)) continue;
    var wtPath = piStrField(entry.worktreePath);
    var sessionId = piStrField(entry.sessionId);
    // a row on this very checkout that the app calls its primary builder is the Primary's own inbox, not a child
    if (wtPath) {
      var bw = appWs(id, null);
      if (bw && bw.builderType === ah.cfg('devswarm_sup.as_primary_type')) {
        var wc = ah.repo.context(wtPath);
        if (wc.unsure) { ah.unable('devswarm-parent-inbox:row_context'); wc = { root: null }; }
        if (wc.root === ctx.top) {
          // the app's own builder row of this checkout is the Primary's inbound mail, shown through the own-inbox segment
          var rowUnread = piFinite(entry.directUnread) ? entry.directUnread : (piFinite(entry.unread) ? entry.unread : 0);
          out.ownExtra += rowUnread + (foldedUnread[id] || 0);
          out.ownExtraSig.push([id, entry.cursor, entry.total, rowUnread, foldedSig[id] || []]); // which mail, not just how many (#709)
          if (!out.ownExtraUrgency) out.ownExtraUrgency = entry.urgencyMax || null;
          continue;
        }
      }
    }
    var dKey = wtPath ? ah.mesh.repoKey(wtPath) : null;
    if (key && dKey && dKey !== key) continue; // another project's workspace
    var rawUnread = entry.directUnread !== undefined ? entry.directUnread : entry.unread;
    var unreadKnown = piFinite(rawUnread) && rawUnread >= 0 && Math.floor(rawUnread) === rawUnread;
    var unread = piLiveCeiling(key, id, entry, unreadKnown ? rawUnread : 0, now) + (foldedUnread[id] || 0);
    var total = piFinite(entry.total) ? entry.total : 0;
    var cursor = piFinite(entry.cursor) ? entry.cursor : 0;
    var urgencyMax = entry.urgencyMax || null;
    var readUnacked = unread > 0 && piFinite(entry.oldestDirectUnreadTs) ? piReadUnacked(home, id, entry.oldestDirectUnreadTs, now) : null;
    var vv = piJson(piDevswarmDir(home) + '/' + ah.cfg('mesh_write.dir_liveness') + '/' + id + '.json');
    var verdict = vv && typeof vv === 'object' ? vv : null;
    var status = entry && typeof entry.status === 'string' ? entry.status : (verdict && typeof verdict.status === 'string' ? verdict.status : null);
    var stuck = status !== null && piStuck(status);
    var notDraining = !!(verdict && verdict.notDraining);
    // a backlog that does not drain on a child running an older build is a build problem, not neglect
    var staleBuild = null;
    if (notDraining) {
      if (!ctx.newest.known) { ctx.newest.value = piNewestVersion(home); ctx.newest.known = true; }
      if (ctx.newest.value) staleBuild = piStaleBuild(home, id, ctx.newest.value);
    }
    var notDrainingForLabel = notDraining && staleBuild === null;
    var archiveReady = entry.archive_ready === true;
    var archiveReadyQuiet = false;
    if (archiveReady && unread > 0 && entry.archive_request_only_unread === true) {
      var liveSession = false;
      if (entry.sessionId) liveSession = ah.mesh.sessionAlive(piStrField(entry.sessionId));
      archiveReadyQuiet = !liveSession;
    }
    var archiveRequestPending = entry.archive_request_only_unread === true;
    var archiveRequestAgeMs = archiveRequestPending && piFinite(entry.oldestDirectUnreadTs) ? now - entry.oldestDirectUnreadTs : null;
    var archiveRequestStale = archiveRequestAgeMs !== null && archiveRequestAgeMs >= renagMs;
    var archiveRequestQuiet = archiveRequestPending && !archiveRequestStale;
    var nagIgnored = ignoreIds[id] === true;
    var oldestForGate = piFinite(entry.oldestDirectUnreadTs) ? entry.oldestDirectUnreadTs : null;
    var senderRaw = entry.oldestDirectUnreadSender;
    var graced = false;
    if (unread > 0 && oldestForGate !== null) {
      var ageMs = now - oldestForGate;
      if (ageMs >= graceMs) graced = false;
      else if (senderRaw != null && ctx.primaryId != null && String(senderRaw) !== String(ctx.primaryId)) graced = false;
      else graced = true;
    }
    var unreadForNag = unread > 0 && !graced;
    var rowWs = Object.prototype.hasOwnProperty.call(appRows, id) ? appRows[id] : appWs(id, wtPath);
    var st = enrich ? JSON.parse(ahHost.piRow(id, wtPath, sessionId, key, now))
      : piClosedRow(ctx, id, wtPath, rowWs);
    if (st.unsure) { ah.unable('devswarm-parent-inbox:row_state'); st = { unsure: false, marker: false, app: false }; } // taken as not put away
    var archivedRow = st.marker;
    var appArchivedRow = st.app;
    var rowParked = piRowParked(ctx, id, wtPath, sessionId, entry, rowWs, unreadKnown ? unread : null, !enrich);
    if (rowParked) {
      if (stuck || notDraining) waste.note(ctx.sid, 'stale_flag_on_parked', ah.cfg('devswarm_parent.parked_metric_source'), 0);
      stuck = false;
      notDraining = false;
      notDrainingForLabel = false;
    }
    var ownerFocused = !!(focusedId && rowWs && rowWs.id === focusedId);
    // GH #508 (devswarm.skipArchivedChildren): piRow decides natively whether an explicitly ARCHIVED child is closed (st.closed); off or unsure: as before.
    var closedRow = st.closed === true;
    var wantsAttention = ((unreadForNag && !archiveRequestQuiet) || stuck || (notDraining && !archiveRequestQuiet)) && !archiveReadyQuiet && !nagIgnored && !appArchivedRow && !ownerFocused;
    if (wantsAttention && closedRow) ah.metric('devswarm_archived_child_skipped', ['check', 'attention', 'reason', String(st.why)]);
    else if (wantsAttention && st.marker && st.why) ah.metric('devswarm_archived_child_kept', ['reason', String(st.why)]);
    if (wantsAttention && !closedRow) {
      var wsName = (rowWs && rowWs.label) || piReadName(home, id);
      var reportUnread = graced ? 0 : unread;
      out.attention.push({
        id: id, parked: rowParked, unread: reportUnread, cursor: cursor, total: total, status: rowParked ? null : status, urgencyMax: graced ? null : urgencyMax, wsName: wsName,
        oldestUnreadTs: graced ? null : oldestForGate, notDraining: notDrainingForLabel, readUnacked: graced ? null : readUnacked, staleAntiHallMessage: staleBuild ? staleBuild.message : null,
      });
    }
    if (archiveReady && !appArchivedRow && !ownerFocused && !st.ignored && piArchiveCooldown(home, id, now) && !piAutoArchiveOwns(home, id, now)
        && !(archiveRequestQuiet && !archiveReadyQuiet)) {
      if (closedRow) ah.metric('devswarm_archived_child_skipped', ['check', 'archive_ready', 'reason', String(st.why)]);
      else out.archiveList.push(id);
    }
    // the live-table row
    var archivedSuperseded = !archivedRow && st.superseded;
    if (!archivedRow && appArchivedRow) archivedRow = true;
    var hb = enrich ? piJson(piDevswarmDir(home) + '/' + ah.cfg('mesh_write.dir_heartbeats') + '/' + id + '.json') : null;
    var heartbeat = hb && typeof hb === 'object' ? hb : null;
    var lastOut = verdict && piFinite(verdict.lastOutboundTs) ? verdict.lastOutboundTs : null;
    var a = (lastOut !== null ? lastOut : 0), b = heartbeat && piFinite(heartbeat.ts) ? heartbeat.ts : 0, best = Math.max(a, b);
    var activityTs = best > 0 ? best : null;
    var dormant = false, idleAlive = false, idleMs = 0;
    if (enrich && !archivedRow) {
      var act = JSON.parse(ahHost.piActivity(id, wtPath, sessionId, lastOut, key, now));
      if (act.unsure) { ah.unable('devswarm-parent-inbox:row_activity'); act = { idleMs: 0, ts: null, dormant: false, idleAlive: false }; }
      idleMs = act.idleMs;
      if (act.ts !== null && (!piFinite(activityTs) || act.ts > activityTs)) activityTs = act.ts;
      dormant = act.dormant;
      idleAlive = act.idleAlive;
    }
    var staleLabel = { label: text.render(ah.cfg('devswarm_parent.stale_build_label'), { version: staleBuild ? staleBuild.version : '' }), rank: piLabel('not_draining').rank };
    var ds = (staleBuild && !appArchivedRow) ? staleLabel : rowParked && !archivedRow ? piLabel('parked')
      : archivedRow ? (appArchivedRow ? piLabel('archived') : (notDrainingForLabel ? piLabel('not_draining') : piLabel('archived')))
        : archivedSuperseded ? (notDrainingForLabel ? piLabel('not_draining') : piLabel('superseded'))
          : piDisplayStatus(archiveReady, status, activityTs, now, dormant, notDrainingForLabel, idleAlive, idleMs);
    if (archiveReadyQuiet && !archivedRow && !archivedSuperseded && ds.label === piLabel('not_draining').label) {
      ds = piDisplayStatus(archiveReady, status, activityTs, now, dormant, false, idleAlive, idleMs);
    }
    var finishCell = piDoneState(entry, heartbeat), planOpen = false, rowPlanKey = null, working = /^working\b/.test(finishCell);
    // GH #744: idleness is proven only by a plan state that was actually read: tracking off, or a plan the host could not read, is unknown
    var planUnknown = gates.setting('devswarm_prompt.plan_tracking_setting', true, ctx.pluginRoot) === false || !enrich;
    if (enrich && /^working\b/.test(finishCell) && !planUnknown) {
      var pf = JSON.parse(ahHost.piFinish(id, wtPath, now));
      if (pf.unsure) { ah.unable('devswarm-parent-inbox:row_finish'); pf = { label: null }; planUnknown = true; }
      if (pf.label !== null) { planOpen = !piPlanDone(pf.label); rowPlanKey = pf.key; finishCell = piPlanCell(home, pf, dormant, finishCell, rowParked, ctx.sid); }
    }
    // #844 item 4: roster flags the Primary must act on (an order line and a parent Stop-gate count, not only a table cell)
    // (only a child still active: one idle past the idle-order threshold gets the idle order instead, never both)
    if (enrich && working && !archivedRow && !appArchivedRow && !archivedSuperseded && !rowParked && !dormant && !closedRow
      && activityTs !== null && now - activityTs < idleOrder.afterMs()) {
      var flags = piRowFlags(home, id, wtPath, rowPlanKey, heartbeat, entry, now);
      if (flags.length) out.flagCands.push({ id: id, label: (rowWs && rowWs.label) || piReadName(home, id) || id, reasons: flags });
    }
    // GH #744: a live, unarchived child idle past guards.idleOrderAfterMin with no open plan, no unread mail and no done ruling is a candidate for the idle order
    if (idleOrder.enabled() && !archivedRow && !appArchivedRow && !archivedSuperseded && activityTs !== null && now - activityTs >= idleOrder.afterMs()) {
      var idleKind = ah.cfg('idle_order.kind_workspace'), idleWhy = '';
      var doneRuling = !!(entry && ((entry.gates && entry.gates.done === true) || entry.archive_ready === true));
      if (doneRuling) idleWhy = 'done';
      else if (rowParked) idleWhy = 'parked';
      else if (nagIgnored || st.ignored || closedRow) idleWhy = 'done';
      else if (ownerFocused) idleWhy = 'focused';
      // GH #876: a pending archive-request is unread mail that only the child can clear; it must not silence the order that asked for it
      else if ((unread > 0 || !unreadKnown) && !(unreadKnown && entry.archive_request_only_unread === true)) idleWhy = 'unread';
      else if (planOpen) idleWhy = 'plan';
      else if (planUnknown) idleWhy = 'plan_unknown';
      else if (wtPath && sessionId) {
        var ib = ah.mesh.childBusy(id, wtPath, sessionId, now, ah.cfg('devswarm_role.pg_set_busy_fresh').default * ah.cfgNum('devswarm_role.pg_ms_per_min'));
        if (ib.none !== true && (ib.busy || ib.waiting)) idleWhy = 'busy';
      }
      if (idleWhy !== '') { idleOrder.skip(idleKind, idleWhy); out.idleKeep.push(id); }
      else out.idleCands.push({ id: id, label: (rowWs && rowWs.label) || piReadName(home, id) || id, idleMs: now - activityTs, merged: entry.mergedVerified === true });
      out.stallKeep.push(id); // idle, not stalled: its stall record is carried, not counted as acted on
    } else if (idleOrder.stallEnabled() && enrich && !archivedRow && !appArchivedRow && !archivedSuperseded && activityTs !== null && now - activityTs < idleOrder.afterMs() && wtPath) {
      // GH #876: reports working (recent activity) but delivers nothing for guards.stallOrderAfterMin (GH #1297: no completed task or PR progress; commits only without either). Not judged while done, parked,
      // ignored, focused or holding unread mail (those have their own nudges); a worktree git cannot date is unknown, never stalled.
      var stallWhy = '';
      var stallDone = !!(entry && ((entry.gates && entry.gates.done === true) || entry.archive_ready === true));
      if (stallDone || rowParked || nagIgnored || st.ignored || closedRow) stallWhy = 'done';
      else if (ownerFocused) stallWhy = 'focused';
      else if (unread > 0 || !unreadKnown) stallWhy = 'unread';
      if (stallWhy === '') {
        var prev = prevSince[id] || null;
        // progress is never older than when the child was first seen working (a worktree cut from an old commit is not stalled at once)
        var seenAt = prev && piFinite(prev.at) ? prev.at : now;
        // GH #1297: progress is a completed task or PR progress (opened, review activity, merged or closed), not a commit or a push
        var tk = piStallTasks(home, wtPath, now), pg = piStallPr(home, wtPath, ghCache), rec = { at: seenAt }, progressTs;
        if (pg.tracked) {
          // the PR clock starts when the fingerprint is first seen (so an upgrade or a newly followed repo is not ordered at once) and
          // restarts whenever it changes; a turn where the repo is not followed carries the last fingerprint and its time
          rec.pr = pg.fp;
          rec.prAt = prev && typeof prev.pr === 'string' && prev.pr === pg.fp && piFinite(prev.prAt) ? prev.prAt : now;
        } else if (prev && typeof prev.pr === 'string' && piFinite(prev.prAt)) {
          rec.pr = prev.pr;
          rec.prAt = prev.prAt;
        }
        out.stallSince[id] = rec;
        if (tk.known || pg.known) {
          progressTs = Math.max(seenAt, tk.doneMs !== null ? tk.doneMs : 0, piFinite(rec.prAt) ? rec.prAt : 0);
          if (now - progressTs >= idleOrder.stallAfterMs()) out.stallCands.push({ id: id, label: (rowWs && rowWs.label) || piReadName(home, id) || id, idleMs: now - progressTs });
        } else {
          // no task and no PR data: the commit clock (the later of the worktree's newest commit and when it was first seen working)
          var sp = JSON.parse(ahHost.piProgress(wtPath));
          progressTs = Math.max(piFinite(sp.commitMs) ? sp.commitMs : 0, seenAt);
          // opt-in (guards.stallSkipPushed, default off since GH #1297): a workspace whose own newest commit is pushed counts as delivered
          var pushedOwn = ah.settings.bool('idle_order.sw_stall_pushed') && entry && entry.noUpstream === false && entry.unpushed === 0
            && piFinite(sp.createdMs) && piFinite(sp.commitMs) && sp.commitMs >= sp.createdMs;
          if (sp.unsure || !piFinite(sp.commitMs)) stallWhy = 'unknown_state';
          else if (pushedOwn) stallWhy = 'delivered';
          else if (now - progressTs >= idleOrder.stallAfterMs()) out.stallCands.push({ id: id, label: (rowWs && rowWs.label) || piReadName(home, id) || id, idleMs: now - progressTs });
        }
      }
      if (stallWhy !== '') {
        // still working, only silenced this turn (unread mail such as the Primary's own status check, focus...): its first-seen time is
        // carried, so answering mail neither restarts the stall clock nor re-arms the ladder back to the status check
        if (!Object.prototype.hasOwnProperty.call(out.stallSince, id) && prevSince[id] && piFinite(prevSince[id].at)) out.stallSince[id] = prevSince[id];
        idleOrder.skip(ah.cfg('idle_order.kind_stall'), stallWhy);
        out.stallKeep.push(id);
      }
    }
    var appMarks = '';
    if (rowWs) {
      if (rowWs.finish) finishCell = finishCell === ah.cfg('devswarm_parent.relative_none') ? rowWs.finish : finishCell + ' · ' + rowWs.finish;
      appMarks = piAppMarks(rowWs, rowWs.brief, !!(focusedId && rowWs.id === focusedId));
    }
    out.rows.push({
      id: id, label: ds.label, rank: ds.rank, finish: finishCell, appRank: rowWs && piFinite(rowWs.rank) ? rowWs.rank : null, appMarks: appMarks,
      unread: unread, lastActivityTs: activityTs, wsName: (rowWs && rowWs.label) || piReadName(home, id),
      unpushed: piFinite(entry.unpushed) ? entry.unpushed : null, noUpstream: entry.noUpstream === true, mergedVerified: entry.mergedVerified,
    });
  }
  return out;
}

// GH #876: the tail of an idle order that names the verified-merged idle children, which can be archived at once ('' when there are none).
function piMergedTail(due, cliPath) {
  var m = due.filter(function (c) { return c.merged === true; });
  if (!m.length) return '';
  return text.render(ah.cfg('idle_order.msg_merged_tail'), { cli: cliPath, list: idleOrder.list(m, 'idle_order.item_ws'), id: m[0].id });
}

// `archiveCooldownElapsed(home, id, now)`: no earlier recommendation, or its cooldown is over.
function piArchiveCooldown(home, id, now) {
  var st = piJson(piDevswarmDir(home) + '/' + ah.cfg('devswarm_parent.dir_archive_nudges') + '/' + id + '.json');
  var last = st && piFinite(st.lastNudgedAt) ? st.lastNudgedAt : null;
  if (last === null) return true;
  return (now - last) >= ah.cfgNum('devswarm_parent.archive_cooldown_ms');
}

// `autoArchiveOwnsRow(home, id, now)`: the supervisor's last sweep owns the row. A record that could say yes needs the capability check, which is not made here: the row is not taken as owned (counted).
function piAutoArchiveOwns(home, id, now) {
  if (ah.settings.str('devswarm_parent.set_auto_archive') === 'off') return false; // the supervisor does not archive on its own
  var st = piJson(piDevswarmDir(home) + '/' + ah.cfg('devswarm_parent.file_auto_archive'));
  if (!st || !Array.isArray(st.owned) || !(now - Number(st.at) < ah.cfgNum('devswarm_parent.auto_archive_window_ms'))) return false;
  if (st.owned.indexOf(String(id)) < 0) return false;
  ah.unable('devswarm-parent-inbox:auto_archive_capability');
  return false;
}

// ---- wake coverage --------------------------------------------------------------------------------------------------------

// `readDescriptors(home)` of the supervisor: the workspace descriptors that name a worktree and a session and a safe id.
function piDescriptors(home) {
  var dir = piDevswarmDir(home) + '/' + ah.cfg('devswarm_role.pg_dir_workspaces'), out = [];
  (piNames(dir) || []).forEach(function (n) {
    if (!/\.json$/.test(n)) return;
    var d = piJson(dir + '/' + n);
    if (!d || !d.worktreePath || !d.sessionId || !piSafeId(d.id)) return;
    if (typeof d.worktreePath !== 'string' || typeof d.sessionId !== 'string') { ah.unable('devswarm-parent-inbox:descriptor_shape'); return; }
    out.push(d);
  });
  return out;
}

// GH #744: the finish label (ah.meshw plan.rs finish_label) is also returned for a plan whose every step is done ("steps N/N done ..."),
// so a label alone does not mean an open plan: a fully done plan leaves its workspace idle like a taskless one.
function piPlanDone(label) {
  return typeof label === 'string' && jx.re('idle_order.re_plan_done').test(label);
}

// GH #744: ms since the last sign of life of a child (its last outbound mail, heartbeat or session activity, as the roster row reads them),
// or null when none is known or the repository key is missing.
function piIdleElapsed(ctx, id, wt, sid) {
  if (!ctx.key) return null;
  var dir = piDevswarmDir(ctx.home);
  var lv = piJson(dir + '/' + ah.cfg('mesh_write.dir_liveness') + '/' + id + '.json');
  var lastOut = lv && typeof lv === 'object' && piFinite(lv.lastOutboundTs) ? lv.lastOutboundTs : null;
  var hb = piJson(dir + '/' + ah.cfg('mesh_write.dir_heartbeats') + '/' + id + '.json');
  var best = Math.max(lastOut !== null ? lastOut : 0, hb && typeof hb === 'object' && piFinite(hb.ts) ? hb.ts : 0);
  var act = JSON.parse(ahHost.piActivity(id, wt, sid, lastOut, ctx.key, ctx.now));
  if (act.unsure) { ah.unable('devswarm-parent-inbox:idle_activity'); return null; }
  if (act.ts !== null && act.ts > best) best = act.ts;
  return best > 0 ? Math.max(0, ctx.now - best) : null;
}

// GH #744: a child idle past guards.idleOrderAfterMin with no step plan open sends no mail, so it needs no mailbox wake path.
function piIdleQuiet(ctx, id, wt, sid, busy) {
  if (!idleOrder.enabled() || (busy && busy.none !== true && (busy.busy || busy.waiting))) return false;
  var idle = piIdleElapsed(ctx, id, wt, sid);
  if (idle === null || idle < idleOrder.afterMs()) return false;
  var pf = JSON.parse(ahHost.piFinish(id, wt, ctx.now));
  return !pf.unsure && (pf.label === null || piPlanDone(pf.label));
}

// The part of `rowEligibility(row, { liveness: true })` the live-child test reads: is the row put away, held, ignored or waiting on a human?
// 'archived' (put away), 'quiet' (alive, but ignored or waiting on a human with a live session: it needs no wake path now) or 'live'.
// `marker` and `app` are the archive verdicts the caller asks for; the liveness is read only when nothing else already skips the row.
function piChildState(ctx, id, wt, sid, marker, appKey) {
  if (marker && JSON.parse(ahHost.piMarker(id, wt, sid)).archived === true) return 'archived';
  if (appKey !== undefined) {
    var a = JSON.parse(ahHost.piApp(id, wt, appKey, ctx.now));
    if (a.unsure) ah.unable('devswarm-parent-inbox:app_verdict');
    else if (a.archived) return 'archived';
  }
  if (ah.settings.touched('devswarm_parent.set_held')) ah.unable('devswarm-parent-inbox:held_partitions'); // the owner's held partitions are not applied here
  if (ahHost.piIgnored(id)) return 'quiet';
  var live = sid ? ah.mesh.sessionAlive(sid) : false;
  if (id !== '' && sid && wt && !(ctx.closedRows && Object.prototype.hasOwnProperty.call(ctx.closedRows, id))) {
    var b = ah.mesh.childBusy(id, wt, sid, ctx.now, ah.cfg('devswarm_role.pg_set_busy_fresh').default * ah.cfgNum('devswarm_role.pg_ms_per_min'));
    if (b.none !== true && b.waiting && live) return 'quiet';
    if (piIdleQuiet(ctx, id, wt, sid, b)) return 'quiet';
  }
  return 'live';
}

// `liveChildState(home, cwd, { excludeHeldIgnored: true, excludeWaitingOnUser: true })`: {known, live, alive}. `live` is the wake-path test
// (a child that can still send mail); `alive` is every child that is not put away, an ignored or waiting one included. The mailbox cron
// is asked for by `live` and deleted only when `alive` is false, so a child that is waiting on the human never loses its wake path.
function piLiveChildren(ctx, cwd) {
  var d = { live: false, alive: false, known: true };
  var descriptors = piDescriptors(ctx.home);
  if (descriptors.length) {
    // a work tree that resolves (a deleted cwd inside its repo) is keyed by its top, as the gate does; only a directory with none uses the cwd's own key
    var idn = ah.mesh.ident(cwd);
    var selfKey = idn.top !== null && idn.top !== undefined ? ah.mesh.repoKey(idn.top) : ah.mesh.repoKey(cwd);
    if (selfKey === null) d = { live: false, alive: false, known: false };
    else {
      // This Primary's own row is told by the checkout around `cwd` (its work-tree top and partition id), not by `cwd` itself: a Primary
      // that sits in a subdirectory of its checkout is the same Primary on every hook, so the UserPromptSubmit order and the Stop gate
      // (which can see different working directories) always read the same children.
      var ident = ah.mesh.ident(cwd);
      var selfRoots = [cwd];
      if (ident.top) selfRoots.push(ident.top);
      selfRoots = selfRoots.map(function (r) { var rr = ah.fs.realpath(r); return rr === null ? r : rr; });
      for (var i = 0; i < descriptors.length; i++) {
        var x = descriptors[i];
        if (!x.worktreePath || !x.id) continue;
        if (ident.own && String(x.id) === String(ident.own)) continue; // this Primary's own row
        var real = ah.fs.realpath(x.worktreePath);
        if (selfRoots.indexOf(real === null ? x.worktreePath : real) >= 0) continue; // this Primary's own row
        var dKey = ah.mesh.repoKey(x.worktreePath);
        if (dKey !== selfKey) continue;
        var st = piChildState(ctx, x.id, x.worktreePath, x.sessionId, true, dKey);
        if (st !== 'archived') d.alive = true;
        if (st === 'live') { d.live = true; break; }
      }
    }
  }
  if (d.known && d.live) return d;
  // a live child no descriptor names, found in the app database
  var ac = JSON.parse(ahHost.piAppChildren(cwd, ctx.now));
  if (ac.unsure) { ah.unable('devswarm-parent-inbox:app_children'); ac = { children: [] }; }
  for (var j = 0; j < ac.children.length; j++) {
    var w = ac.children[j];
    var ws = piChildState(ctx, w.id, w.worktreePath, w.sessionId, true, undefined);
    if (ws !== 'archived') d.alive = true;
    if (ws === 'live') { d.live = true; d.known = true; return d; }
  }
  return d;
}

// `watcherLockLive(home, id, now)`: a live Monitor wake-watch holds the lock of `id`.
function piWatcherLock(home, id, now) {
  var lock = piJson(piDevswarmDir(home) + '/' + ah.cfg('devswarm_parent.dir_locks') + '/' + ah.cfg('devswarm_parent.watch_lock_prefix') + id + ah.cfg('devswarm_parent.watch_lock_suffix'));
  if (lock === null) return false;
  var ts = lock && Number(lock.ts);
  var fresh = piFinite(ts) && (now - ts) <= ah.cfgNum('wake_watch.lock_stale_ms');
  var pid = lock && typeof lock.pid === 'number' && isFinite(lock.pid) && Math.floor(lock.pid) === lock.pid ? lock.pid : null;
  var alive = pid !== null ? ahHost.piPid(pid) : null;
  return !!(fresh && alive !== false);
}

// `watcherLiveForWorkspace(home, id, now)`: the id's own lock, or the lock of another row on the same checkout.
function piWatcherLive(home, id, now) {
  if (piWatcherLock(home, id, now)) return true;
  var descriptors = piDescriptors(home), own = null;
  descriptors.forEach(function (d) { if (own === null && String(d.id) === String(id)) own = d; });
  if (!own || !own.worktreePath) return false;
  var forms = function (p) {
    var f = {}, resolved = ah.path.resolveAbs(p);
    f[resolved] = true;
    var r = ah.fs.realpath(resolved);
    if (r !== null) f[r] = true;
    return Object.keys(f);
  };
  var ownForms = forms(own.worktreePath);
  for (var i = 0; i < descriptors.length; i++) {
    var d = descriptors[i];
    if (!d.id || !d.worktreePath || String(d.id) === String(id)) continue;
    if (forms(d.worktreePath).some(function (f) { return ownForms.indexOf(f) >= 0; }) && piWatcherLock(home, d.id, now)) return true;
  }
  return false;
}

// The Stop payload's cron list (Claude Code 2.1.145+, devswarm.cronFromPayload), as the child Stop gate reads it: true when one of the
// session's scheduled jobs is the live recurring mailbox tick job (a job created this turn counts before its first fire is due), false
// when the list is present and holds none, null when the switch is off, the payload carries no list or its entries are not recognised.
function piPayloadCron(p) {
  if (!ah.settings.bool('devswarm_gates.sw_cron_from_payload') || !jx.isObj(p)) return null;
  var list = p[ah.cfg('devswarm_gates.cg_payload_crons_field')];
  if (!Array.isArray(list)) return null;
  var pf = ah.cfg('devswarm_gates.cg_payload_cron_prompt_field'), rf = ah.cfg('devswarm_gates.cg_payload_cron_recurring_field'), sf = ah.cfg('devswarm_gates.cg_payload_cron_schedule_field');
  var known = list.filter(function (c) { return jx.isObj(c) && typeof c[pf] === 'string' && typeof c[rf] === 'boolean'; });
  if (list.length > 0 && known.length === 0) return null;
  var re = new RegExp(ah.cfg('devswarm_gates.cg_cron_prompt_re'));
  return known.some(function (c) { return c[rf] === true && typeof c[sf] === 'string' && c[sf].trim() !== '' && re.test(c[pf]); });
}

// The wake-episode record of a session (state: the last wake-path state, when it was asked; cronSeen: when a Stop payload last listed
// the mailbox tick job, so the prompt line that has no cron list in its own payload still knows it).
function piWakeCtlRel(sid) { return piRel(ah.cfg('devswarm_parent.dir_wake_ctl') + '/' + String(sid).replace(/[^A-Za-z0-9_.-]/g, '_') + '.json'); }
function piWakeCtlRead(sid) {
  var raw = ah.state.readText(piWakeCtlRel(sid)), rec = null;
  try { rec = raw === null ? null : JSON.parse(raw); } catch (e) { /* absent record */ }
  return rec && typeof rec === 'object' && !Array.isArray(rec) ? rec : {};
}

// The age in minutes of the Primary's last inbox tick, or null (no marker). With devswarm.wakeCronOnlyWithChild a marker that predates the
// order to delete the cron counts as absent: the cron it came from is gone, so the first live child must be asked for the cron at once,
// not when the old marker has aged past cronMissingWarnMin.
function piTickAge(tick, now, sid) {
  var ageMin = tick && piFinite(tick.ts) ? Math.max(0, Math.floor((now - tick.ts) / ah.cfgNum('devswarm_prompt.ms_per_minute'))) : null;
  if (ageMin !== null && sid && dwCronOnlyWithChild()) {
    var st = dwCronCtlRead(sid);
    if (st !== null && st.deleted && st.at !== null && tick.ts <= st.at) return null;
  }
  return ageMin;
}

function piClaudePrimary() {
  var raw = ah.env.get(ah.cfg('devswarm_role.agent_env'));
  return (raw === null ? '' : raw.trim().toLowerCase()) === ah.cfg('devswarm_role.claude_agent');
}

// The mailbox-wake line of this turn (`noWakePathLine(wakeCoverage(...))`), or null: only a Claude Primary with a live child (`lc`, read
// by the caller: {known, live}) and no recent tick is told. With no live child there is nothing to hear, so no wake path is asked for.
function piWakeLine(ctx, cwd, cli, opts, lc) {
  if (!lc.known) return null;
  var wanted = ah.settings.bool('wake_watch.set_enabled') !== false;
  // The session heartbeat covers agent wake only; childless startup can leave the mailbox half stopped.
  var live = piWatcherLive(ctx.home, ctx.primaryId, ctx.now);
  var state = !wanted ? 'off' : live ? 'live' : lc.live ? 'missing' : 'idle';
  if (!lc.live) { piWakeEpisode(ctx, state); return null; }
  var tick = piJson(piDevswarmDir(ctx.home) + '/' + ah.cfg('devswarm_parent.dir_wake_tick') + '/' + ctx.primaryId + '.json');
  var ageMin = piTickAge(tick, ctx.now, ctx.sid);
  var warn = piSetDefault('devswarm_parent.set_cron_warn');
  // a tick cron a Stop payload listed lately (a job whose first fire is not yet due leaves no marker) stands in for the tick marker
  var seen = ctx.sid ? piWakeCtlRead(ctx.sid).cronSeen : null;
  if (piPayloadCron(ctx.p) === true) ageMin = 0;
  else if (piFinite(seen) && ctx.now - seen <= warn * ah.cfgNum('devswarm_prompt.ms_per_minute') && (ageMin === null || ageMin > warn)) ageMin = 0;
  if (!(ageMin === null || ageMin > warn)) { piWakeEpisode(ctx, live ? 'live' : 'tick'); return null; }
  var ask = piWakeEpisode(ctx, state);
  var noWatcher = wanted && !live;
  var cron = text.render(ah.cfg('devswarm_parent.wake_cron_part'), { cron: dwWakeCron(), cli: cli, id: ctx.primaryId });
  if (noWatcher) {
    if (!ask) return null;
    var watcher = piWatcherPath(opts, ctx.home);
    if (watcher === null) { ah.unable('devswarm-parent-inbox:watcher_path'); return null; } // no watcher path to name: no wake line
    ctx.wakeArm = true;
    return text.render(ah.cfg('devswarm_parent.wake_both'), { mon: text.render(ah.cfg('devswarm_parent.wake_monitor'), { watcher: watcher }), cron: cron });
  }
  return text.render(ah.cfg('devswarm_parent.wake_tick'), { cron: cron });
}

// State-change delivery is independent of the generic prompt keepalive (including when dedupe is off).
// A recovery resets the episode, while the TOML-backed setting bounds rapid live/missing flaps.
function piWakeEpisode(ctx, state) {
  if (!ctx.sid) return false;
  var rel = piWakeCtlRel(ctx.sid), prev = piWakeCtlRead(ctx.sid);
  var last = typeof prev.lastPrompt === 'number' && isFinite(prev.lastPrompt) ? prev.lastPrompt : null;
  var same = prev.state === state;
  var ask = state === 'missing' && !(same && prev.prompted === true) && (last === null || ctx.now - last >= ah.settings.num('devswarm_parent.set_wake_rearm_cooldown'));
  var rec = { state: state, prompted: ask || (same && prev.prompted === true), lastPrompt: ask ? ctx.now : last };
  if (piFinite(prev.cronSeen)) rec.cronSeen = prev.cronSeen;
  if (!same || ask) ctx.wakeCtl = { rel: rel, rec: rec };
  return ask;
}

// devswarm.wakeCronOnlyWithChild: the ONE order to delete the mailbox cron once no child workspace is alive (none that is not put away), and the bookkeeping that
// makes it one. {text, rec}: `text` is the order (null: none this turn), `rec` the record to write (null: no change). null when the
// switch is off, the session is unknown, or the live children cannot be told. It runs on every turn of the Primary, a cron tick's own
// turn included, so a session that armed the cron before this setting existed is reached too.
function piCronCtl(ctx, lc) {
  if (!dwCronOnlyWithChild() || !ctx.sid || !lc.known) return null;
  var st = dwCronCtlRead(ctx.sid);
  var tick = piJson(piDevswarmDir(ctx.home) + '/' + ah.cfg('devswarm_parent.dir_wake_tick') + '/' + ctx.primaryId + '.json');
  // an inbox tick that ran after the delete order: the cron is armed again, so the record is spent (the next empty moment orders again)
  var spent = st !== null && st.deleted && st.at !== null && tick && piFinite(tick.ts) && tick.ts > st.at;
  if (lc.alive) return spent ? { text: null, rec: { deleted: false, at: ctx.now } } : null; // a waiting or ignored child is still alive
  if (st !== null && st.deleted && !spent) return null;
  return { text: ah.cfg('devswarm_parent.msg_cron_delete'), rec: { deleted: true, at: ctx.now } };
}

// The mailbox watcher path the line names (`preferStableLauncher('wakeWatch', RAW_WATCHER)`).
function piWatcherPath(opts, home) {
  return dwWatcherCmd(home);
}

// ---- the maintainer notices and the session drift -----------------------------------------------------------------------

// `buildMaintainerNoticeSegment(home, repoKey, now)`: null for a feed with nothing unseen, else {text, lastId}: the unseen notices of
// this project, shown once and marked seen (the caller writes the cursor `lastSeenId` after the turn is settled).
function piNotices(home, key, now) {
  var file = piDevswarmDir(home) + '/' + ah.cfg('devswarm_parent.notices_file');
  if (!piPresent(file)) return null;
  if (!ah.settings.bool('devswarm_parent.set_notice_show')) return null;
  var size = ah.fs.size(file);
  if (size !== null && size > ah.cfgNum('script.read_max_bytes')) { ah.unable('devswarm-parent-inbox:notices_big'); return null; }
  var raw = size === null ? null : ah.fs.readText(file);
  var rows = [];
  if (raw !== null) raw.split('\n').forEach(function (line) {
    var t = line.trim();
    if (!t) return;
    var row;
    try { row = JSON.parse(t); } catch (e) { return; }
    if (row && typeof row === 'object' && row.id) rows.push(row);
  });
  var live = rows.filter(function (r) { return !(piFinite(r.expiresAt) && r.expiresAt <= now); });
  live.sort(function (a, b) { return (Number(a.ts) || 0) - (Number(b.ts) || 0); });
  var shown = live.slice(Math.max(0, live.length - ah.cfgNum('devswarm_parent.notice_max_shown')));
  if (!shown.length) return null;
  var cursor = null;
  if (/^[A-Za-z0-9._-]+$/.test(key)) {
    var cv = piJson(piDevswarmDir(home) + '/' + ah.cfg('devswarm_parent.dir_notice_cursor') + '/' + key + '.json');
    cursor = cv && typeof cv.lastSeenId === 'string' ? cv.lastSeenId : null;
  }
  var unseen = shown;
  if (cursor) {
    var idx = -1;
    for (var i = 0; i < shown.length; i++) if (shown[i].id === cursor) { idx = i; break; }
    unseen = idx === -1 ? shown : shown.slice(idx + 1);
  }
  if (!unseen.length) return null;
  var lines = unseen.map(function (n) { return text.render(ah.cfg('devswarm_parent.notice_text'), { text: n.text }); });
  return { text: lines.join('\n') + '\n' + ah.cfg('devswarm_parent.notice_relay'), lastId: unseen[unseen.length - 1].id };
}

// The session-drift notice (`driftNotice(anchorSessionDrift(...))`), or null: a newer session of this worktree is active than the Primary's anchor.
function piDriftNotice(home, top, primaryId, sid, tp) {
  var desc = piJson(piDevswarmDir(home) + '/' + ah.cfg('devswarm_role.pg_dir_workspaces') + '/' + primaryId + '.json');
  var anchorRaw = desc && desc.sessionId;
  var anchor = anchorRaw != null ? String(anchorRaw) : '';
  var d = JSON.parse(ahHost.piDrift(top, anchor, sid != null ? String(sid) : '', tp));
  if (d !== null && d.unsure) { ah.unable('devswarm-parent-inbox:drift'); return null; }
  if (d === null) return null;
  if (sid && String(sid) === d.newest) return null;
  return text.render(ah.cfg('devswarm_parent.drift_notice'), { newest: d.newest, anchor: d.anchor });
}

// ---- orphaned partitions, stale registry rows and the broadcast feed ---------------------------------------------------------

// GH #862: a pendingQuestions entry the summary flags as an owner chat row (an order, not a workspace's question).
function piOwnerRow(q) { return !!q && typeof q === 'object' && q[ah.cfg('mesh_write.owner_chat_flag')] === true; }

// GH #862: one order per unanswered owner chat row (the text as the owner wrote it, capped by the summary).
function piOwnerSegment(rows, previews, cli) {
  var max = ah.cfgNum('devswarm_parent.max_listed');
  return rows.slice(-max).map(function (q) {
    var body = previews && previews[String(q.seq)] != null ? String(previews[String(q.seq)]) : ah.cfg('devswarm_parent.broadcast_no_summary');
    return text.render(ah.cfg('devswarm_parent.owner_chat_row'), { body: body, cli: cli, seq: q.seq });
  }).join('\n');
}

// `buildOrphansSegment(list)` / `buildStaleRegistrySegment(list)`: partitions or rows named by id with their unread count, null for none.
function piIssueSegment(list, headKey, cli) {
  var safe = list.filter(function (o) { return o && o.id != null && piSafeId(String(o.id)); });
  if (!safe.length) return null;
  safe.sort(function (a, b) { return (Number(b.unread) || 0) - (Number(a.unread) || 0); });
  var max = ah.cfgNum('devswarm_parent.max_mesh_issues');
  var shown = safe.slice(0, max).map(function (o) { return text.render(ah.cfg('devswarm_parent.issue_part'), { id: o.id, unread: piFinite(o.unread) ? o.unread : 0 }); });
  var extra = safe.length > max ? text.render(ah.cfg('devswarm_parent.issue_extra'), { n: safe.length - max }) : '';
  return text.render(ah.cfg(headKey), { count: safe.length, shown: shown.join(ah.cfg('devswarm_parent.issue_joiner')), extra: extra, cli: cli });
}

// `broadcastKey(r)`.
function piBroadcastKey(r) {
  var who = r && r.fromLabel != null ? r.fromLabel : (r && r.from != null ? r.from : '?');
  return who + '\0' + (r && r.ts != null ? r.ts : '') + '\0' + (r && r.summary != null ? r.summary : '');
}

// The once-per-session record of the orphaned-mesh warning (devswarm.orphanWarningOnce, GH #419): the warning is shown again only
// when the SET of orphaned partition ids changes, never because an unread count moved or the keepalive ran out.
function piOrphansSeenRel(sessionRaw) {
  var safe = String(sessionRaw || ah.cfg('devswarm_parent.broadcast_no_session')).replace(/[^A-Za-z0-9_.-]/g, '_');
  return piRel(ah.cfg('devswarm_parent.dir_orphans_seen') + '/' + safe + '.json');
}
function piOrphansSig(list) {
  return ah.sha1(list.filter(function (o) { return o && o.id != null; }).map(function (o) { return String(o.id); }).sort().join(','));
}
function piOrphansSeen(sessionRaw, sig) {
  var raw = ah.state.readText(piOrphansSeenRel(sessionRaw));
  if (raw === null) return false;
  try { var j = JSON.parse(raw); return !!j && j.sig === sig; } catch (e) { return false; }
}

function piBroadcastSeenRel(sessionRaw) {
  var safe = String(sessionRaw || ah.cfg('devswarm_parent.broadcast_no_session')).replace(/[^A-Za-z0-9_.-]/g, '_');
  return piRel(ah.cfg('devswarm_parent.dir_broadcast_seen') + '/' + safe + '.json');
}

// `visibleBroadcastRows(rows, home, sessionId, now, env)` up to the write: {rows: the unseen ones, seen: the keys to remember (null for no write)}.
function piBroadcastRows(rows, home, sessionRaw, now) {
  var maxEnv = ah.env.get(ah.cfg('devswarm_parent.env_broadcast_max_age'));
  var n = Number(maxEnv === null ? undefined : maxEnv);
  var maxAge = isFinite(n) && n >= 0 ? n : ah.cfgNum('devswarm_parent.broadcast_max_age_ms');
  var fresh = rows.filter(function (r) { return !isFinite(now) || !r || !piFinite(r.ts) || (now - r.ts) <= maxAge; });
  var seen = [];
  var raw = ah.state.readText(piBroadcastSeenRel(sessionRaw));
  if (raw !== null) { try { var j = JSON.parse(raw); if (j && Array.isArray(j.keys)) seen = j.keys; } catch (e) { seen = []; } }
  var seenSet = {};
  seen.forEach(function (k) { seenSet[k] = true; });
  var unseen = fresh.filter(function (r) { return !Object.prototype.hasOwnProperty.call(seenSet, piBroadcastKey(r)); });
  return { rows: unseen, seen: unseen.length ? Array.from(new Set(seen)).concat(unseen.map(piBroadcastKey)) : null };
}

// `buildBroadcastSegment(rows, home)` with no Jev labels.
function piBroadcastSegment(rows) {
  var capped = rows.slice(-ah.cfgNum('devswarm_parent.max_listed'));
  var shown = capped.map(function (r) {
    var who = r.from != null ? r.from : ah.cfg('devswarm_parent.broadcast_no_sender');
    var max = ah.cfgNum('devswarm_parent.broadcast_body_max');
    var body = r.summary != null && r.summary !== '' ? (String(r.summary).length > max ? String(r.summary).slice(0, max) + '…' : String(r.summary)) : ah.cfg('devswarm_parent.broadcast_no_summary');
    return text.render(ah.cfg('devswarm_parent.broadcast_line'), { urgent: piHigh(r.urgency) ? ah.cfg('devswarm_parent.broadcast_urgent_tag') : '', kind: '', who: who, body: body });
  });
  return ah.cfg('devswarm_parent.broadcast_head') + shown.join('\n');
}

// ---- the newest anti-hall build on the machine ------------------------------------------------------------------------------

function piSemver(v) { return typeof v === 'string' && jx.isSemver(v); }

// `readJsonBounded(file)` of update.js: null for a file over the cap, unreadable or not JSON.
function piJsonBounded(p) {
  var size = ah.fs.size(p);
  if (size === null || size > ah.cfgNum('devswarm_parent.version_read_max')) return null;
  return piJson(p);
}

// `newestKnownAntiHallVersion({ env, home })`: the highest of the registered, the cached and the marketplace version, or null.
function piNewestVersion(home) {
  var owner = ah.plugin.install(), marketplace = owner && owner.marketplace ? owner.marketplace : home + '/' + ah.cfg('devswarm_parent.marketplace_default');
  var override = ah.env.get(ah.cfg('devswarm_parent.env_marketplace_dir'));
  if (override && ah.path.isAbsolute(override) && ah.fs.isDir(override)) marketplace = override;
  var root = ah.path.resolveAbs(marketplace + '/../..');
  var installed = null;
  var data = piJsonBounded(owner ? owner.registry : root + '/' + ah.cfg('devswarm_parent.installed_rel'));
  if (data && typeof data === 'object') {
    var reg = data.plugins && typeof data.plugins === 'object' ? data.plugins : data;
    var entry = reg[owner ? owner.key : ah.cfg('devswarm_parent.plugin_registry_key')];
    if (Array.isArray(entry)) {
      var valid = entry.filter(function (e) { return e && typeof e === 'object' && piSemver(e.version); });
      var pick = null;
      ah.cfg('devswarm_parent.registry_scopes').forEach(function (scope) { if (pick === null) valid.forEach(function (e) { if (pick === null && e.scope === scope) pick = e; }); });
      if (pick === null) pick = valid[0] || null;
      installed = pick ? pick.version : null;
    } else if (typeof entry === 'string') installed = piSemver(entry) ? entry : null;
    else if (entry && typeof entry === 'object' && piSemver(entry.version)) installed = entry.version;
  }
  var cacheRoot = owner ? owner.cache : root + '/' + ah.cfg('devswarm_parent.cache_rel');
  var cached = null;
  var names = ah.fs.readdir(cacheRoot);
  if (names !== null) {
    var versions = names.filter(function (n) { return ah.fs.kind(cacheRoot + '/' + n) === 'dir' && piSemver(n); });
    if (versions.length) cached = versions.sort(jx.cmpVersions).pop();
  }
  var manifest = piJsonBounded(marketplace + '/' + ah.cfg('devswarm_parent.plugin_json_rel'));
  var fromMarketplace = manifest && piSemver(manifest.version) ? manifest.version : null;
  var newest = null;
  [installed, cached, fromMarketplace].forEach(function (v) { if (piSemver(v) && (!newest || jx.cmpVersions(v, newest) > 0)) newest = v; });
  return newest === null ? null : { version: newest, cacheRoot: cacheRoot };
}

// `staleAntiHallMessage(recorded, newest, cliPath)` for a child whose heartbeat records an older build, else null.
function piStaleBuild(home, id, newest) {
  var hb = piJson(piDevswarmDir(home) + '/' + ah.cfg('mesh_write.dir_heartbeats') + '/' + id + '.json');
  var rec = hb && typeof hb.version === 'string' ? hb.version : null;
  if (!(piSemver(rec) && jx.cmpVersions(rec, newest.version) < 0)) return null;
  var cmd = ah.cfg('devswarm_parent.stale_build_cmd'); // the native thin client drains it; no per-version script path
  return { version: rec, message: text.render(ah.cfg('devswarm_parent.stale_build_message'), { version: rec, cmd: cmd }) };
}

// `tokenUsage.fmt(n)`.
function piTokens(n) {
  var v = Number(n) || 0;
  if (v >= ah.cfgNum('devswarm_parent.tokens_million_at')) return text.render(ah.cfg('devswarm_parent.tokens_million'), { v: Math.round(v / (ah.cfgNum('devswarm_parent.tokens_million_at') / 10)) / 10 });
  if (v >= ah.cfgNum('devswarm_parent.tokens_thousand_at')) return text.render(ah.cfg('devswarm_parent.tokens_thousand'), { v: Math.round(v / ah.cfgNum('devswarm_parent.tokens_thousand_at')) });
  return String(Math.round(v));
}

// #844 item 4: why a working child needs the Primary to ask it (each threshold in devswarm_parent.flag_*): an active straying warning
// (token burn, drift, ...), a heartbeat older than flag_stale_ms, commits unpushed with the newest older than flag_unpushed_ms.
function piRowFlags(home, id, wtPath, planKey, heartbeat, entry, now) {
  if (!ah.settings.bool('devswarm_parent.set_roster_orders')) return [];
  var out = [], minMs = ah.cfgNum('devswarm_role.pg_ms_per_min');
  if (piSafeId(planKey)) {
    var stray = piJson(piDevswarmDir(home) + '/' + ah.cfg('devswarm_parent.dir_stray') + '/' + planKey + '.json');
    var active = stray && Array.isArray(stray.active) ? stray.active.filter(function (a) { return a && typeof a.signal === 'string'; }) : [];
    if (active.length) out.push(text.render(ah.cfg('devswarm_parent.flag_reason_straying'), { signals: Array.from(new Set(active.map(function (a) { return a.signal; }))).join('+') }));
  }
  var beat = heartbeat && piFinite(heartbeat.ts) ? heartbeat.ts : null;
  if (beat !== null && beat <= now && now - beat >= ah.cfgNum('devswarm_parent.flag_stale_ms')) {
    out.push(text.render(ah.cfg('devswarm_parent.flag_reason_stale'), { min: String(Math.floor((now - beat) / minMs)) }));
  }
  if (wtPath && piFinite(entry.unpushed) && entry.unpushed > 0) {
    var sp = JSON.parse(ahHost.piProgress(wtPath));
    // the newest commit must be the workspace's own: one older than the checkout was inherited from the commit it was cut from
    var ownCommit = !piFinite(sp.createdMs) || sp.commitMs >= sp.createdMs;
    if (!sp.unsure && piFinite(sp.commitMs) && ownCommit && sp.commitMs <= now && now - sp.commitMs >= ah.cfgNum('devswarm_parent.flag_unpushed_ms')) {
      out.push(text.render(ah.cfg('devswarm_parent.flag_reason_unpushed'), { n: String(entry.unpushed), min: String(Math.floor((now - sp.commitMs) / minMs)) }));
    }
  }
  return out;
}

// The order line for the flagged children, and the record the parent Stop gate counts (devswarm_parent.dir_flags/<key>.json).
function piFlagOrder(cands, cliPath) {
  var max = ah.cfgNum('devswarm_parent.flag_list_max');
  var list = cands.slice(0, max).map(function (c) { return text.render(ah.cfg('devswarm_parent.flag_item'), { title: c.label, reasons: c.reasons.join(ah.cfg('devswarm_parent.flag_reason_sep')) }); });
  var more = cands.length > max ? text.render(ah.cfg('devswarm_parent.flag_more'), { n: String(cands.length - max) }) : '';
  return text.render(ah.cfg('devswarm_parent.msg_flag_order'), { n: String(cands.length), list: list.join(ah.cfg('devswarm_parent.flag_item_sep')) + more, cli: cliPath, id: cands[0].id });
}

// The finish cell of a working row whose workspace has a step plan: the label with the token burn, the tagged extras and a straying warning.
// An error in the add-ons leaves the plain cell, as Node's try/catch does.
function piPlanCell(home, pf, dormant, plain, parked, sid) {
  var label = pf.label;
  if (piSafeId(pf.key)) {
    var tok = piJson(piDevswarmDir(home) + '/' + ah.cfg('devswarm_parent.dir_token_usage') + '/' + pf.key + '.json');
    var known = tok && typeof tok === 'object' && piFinite(tok.total) && tok.total >= 0;
    if (ah.settings.bool('devswarm_parent.sw_token_unknown')) {
      var source = known && typeof tok.file === 'string' ? ah.fs.lstat(tok.file) : null;
      known = !!(source && source.kind === ah.cfg('devswarm_parent.token_file_kind') && piFinite(tok.offset) && tok.offset >= 0 && source.size >= tok.offset
        && source.size - tok.offset <= ah.settings.num('devswarm_parent.token_offset_tolerance_bytes')
        && piFinite(tok.updated_at) && tok.updated_at <= ah.clock.now() && ah.clock.now() - tok.updated_at <= ah.settings.num('devswarm_parent.num_token_fresh_ms')
        && (source.size > tok.offset || source.mtimeMs <= tok.updated_at));
      if (!known) { label += ah.cfg('devswarm_parent.plan_tokens_unknown'); ah.metric('token_usage_unresolved'); }
    } else known = known && tok.total > 0;
    if (known) label += text.render(ah.cfg('devswarm_parent.plan_tokens'), { tokens: piTokens(tok.total) });
  }
  if (pf.extras) label += text.render(ah.cfg('devswarm_parent.plan_extras'), { n: pf.extras, s: pf.extras === 1 ? '' : 's' });
  var stray = piJson(piDevswarmDir(home) + '/' + ah.cfg('devswarm_parent.dir_stray') + '/' + pf.key + '.json');
  var active = stray && Array.isArray(stray.active) ? stray.active : [];
  if (parked) {
    var hidden = ah.cfg('devswarm_parent.parked_hide_signals');
    var kept = active.filter(function (a) { return !a || hidden.indexOf(a.signal) < 0; });
    if (kept.length < active.length) waste.note(sid, 'stale_flag_on_parked', ah.cfg('devswarm_parent.parked_metric_source'), 0);
    active = kept;
  }
  if (active.length && !dormant) {
    try { label += text.render(ah.cfg('devswarm_parent.plan_straying'), { signals: Array.from(new Set(active.map(function (a) { return a.signal; }))).join('+') }); } catch (e) { return plain; }
  }
  return label;
}

// ---- the screenshot-sync ask and the app-still-open note -------------------------------------------------------------------

// `uiSyncAskPath` relative to the home: the once-per-session-per-set marker.
function piAskRel(sessionRaw, ids) {
  var h = ah.sha1(String(sessionRaw || '') + '\u0000' + ids.slice().sort().join(',')).slice(0, ah.cfgNum('devswarm_parent.ask_hash_len'));
  return piRel(ah.cfg('devswarm_parent.dir_ui_sync') + '/' + h + '.json');
}

// `uiSyncAsk(...)` and `appLiveArchivedNote(...)`: {texts: [...], writes: [{rel, ids}]} for a turn with rows. A marker that exists says it was asked.
function piSyncNotes(ctx, rows, unreadable, sessionRaw) {
  var out = { texts: [], writes: [] };
  var conflicts = [];
  var as = piJson(piDevswarmDir(ctx.home) + '/' + ah.cfg('devswarm_parent.app_state_file'));
  if (as && Array.isArray(as.openButMarkedArchived)) {
    conflicts = as.openButMarkedArchived.filter(function (c) {
      if (!(c && c.worktreePath)) return false;
      return ah.mesh.repoKey(String(c.worktreePath)) === ctx.key;
    });
  }
  var ids = [], why = '';
  if (unreadable && conflicts.length) {
    ids = conflicts.map(function (c) { return String(c.id); });
    why = text.render(ah.cfg('devswarm_parent.ask_conflict'), { labels: conflicts.map(function (c) { return text.render(ah.cfg('devswarm_parent.ask_label'), { label: c.label || c.id }); }).join(', ') });
  } else if (unreadable && rows.length) {
    ids = rows.map(function (r) { return String(r.id); });
    why = ah.cfg('devswarm_parent.ask_unreadable');
  }
  if (ids.length) {
    var rel = piAskRel(sessionRaw, ids);
    if (!piPresent(ctx.home + '/' + rel)) {
      out.texts.push({ rank: 70, text: text.render(ah.cfg('devswarm_parent.ask_text'), { why: why }) });
      out.writes.push({ rel: rel, ids: ids });
    }
  }
  var live = conflicts.filter(function (c) { return c && c.localArchive === true && c.cmd; });
  if (live.length) {
    var lids = live.map(function (c) { return String(c.id); });
    var lrel = piAskRel(ah.cfg('devswarm_parent.ask_prefix_live') + String(sessionRaw || ''), lids);
    if (!piPresent(ctx.home + '/' + lrel)) {
      out.texts.push({ rank: 71, text: text.render(ah.cfg('devswarm_parent.app_live_text'), { n: live.length, cmds: live.map(function (c) { return c.cmd; }).join(ah.cfg('devswarm_parent.app_live_joiner')) }) });
      out.writes.push({ rel: lrel, ids: lids });
    }
  }
  return out;
}

// ---- the questions the Primary was asked ---------------------------------------------------------------------------------------

// `readReplyState(repoKey, home)`: sender id -> {lastReplyTs}, folded from the project's reply log (a snapshot or appended records).
function piReplyState(home, key) {
  var out = Object.create(null);
  var p = piDevswarmDir(home) + '/' + ah.cfg('devswarm_parent.dir_reply_state') + '/' + String(key).replace(/[^A-Za-z0-9_.-]/g, '_') + ah.cfg('devswarm_parent.reply_state_suffix');
  var size = ah.fs.size(p);
  if (size === null) return out;
  if (size > ah.cfgNum('script.read_max_bytes')) { ah.unable('devswarm-parent-inbox:reply_state_big'); return out; }
  var raw = ah.fs.readText(p);
  if (raw === null) return out;
  var bump = function (meshId, ts) {
    if (typeof meshId !== 'string' || !meshId || !piFinite(ts)) return;
    var prior = out[meshId] && piFinite(out[meshId].lastReplyTs) ? out[meshId].lastReplyTs : -Infinity;
    if (ts > prior) out[meshId] = { lastReplyTs: ts };
    else if (!out[meshId]) out[meshId] = { lastReplyTs: ts };
  };
  raw.split('\n').forEach(function (line) {
    var t = line.trim();
    if (!t) return;
    var o;
    try { o = JSON.parse(t); } catch (e) { return; }
    if (!o || typeof o !== 'object' || Array.isArray(o)) return;
    if (typeof o.m === 'string' && piFinite(o.t)) bump(o.m, o.t);
    else Object.keys(o).forEach(function (k) { var v = o[k]; if (v && typeof v === 'object' && piFinite(v.lastReplyTs)) bump(k, v.lastReplyTs); });
  });
  return out;
}

// `unansweredQuestions(pendingQuestions, replyState)`.
function piUnanswered(pending, state) {
  return pending.filter(function (q) {
    try {
      if (!q || typeof q !== 'object') return true;
      var entry = state[q.from];
      var last = entry && piFinite(entry.lastReplyTs) ? entry.lastReplyTs : 0;
      var ts = piFinite(q.ts) ? q.ts : Infinity;
      return ts > last;
    } catch (e) { return true; }
  });
}

// `crossLinkedIdentity(a, b)`.
function piCrossLinked(a, b) {
  if (!a || !b) return false;
  var aId = a.id != null ? String(a.id) : '', bId = b.id != null ? String(b.id) : '';
  if (!aId || !bId || aId === bId) return false;
  var aSess = a.sessionId != null ? String(a.sessionId) : '', bSess = b.sessionId != null ? String(b.sessionId) : '';
  if (aSess && aSess === bId) return true;
  if (bSess && bSess === aId) return true;
  return false;
}

// `recipientFamilyIds(recipientId, rows)`.
function piRecipientFamily(recipientId, rows) {
  var out = Object.create(null);
  if (recipientId == null || String(recipientId) === '') return out;
  var rid = String(recipientId);
  out[rid] = true;
  var self = null;
  rows.forEach(function (r) { if (self === null && r && r.id != null && String(r.id) === rid) self = r; });
  var target = self || { id: rid };
  rows.forEach(function (c) { if (c && c.id != null && piCrossLinked(target, c)) out[String(c.id)] = true; });
  return out;
}

// `collapseFamilies(descriptors, { resolve })`.
function piFamilies(rows, resolve) {
  var cache = Object.create(null), groups = Object.create(null), order = [];
  rows.forEach(function (d) {
    if (!d) return;
    var key = null, wt = d.worktreePath;
    if (wt) {
      if (!Object.prototype.hasOwnProperty.call(cache, wt)) cache[wt] = resolve(wt);
      if (cache[wt]) key = cache[wt];
    }
    if (key === null) key = 'id:' + (d.id != null ? String(d.id) : '');
    if (!Object.prototype.hasOwnProperty.call(groups, key)) { groups[key] = []; order.push(key); }
    groups[key].push(d);
  });
  return order.map(function (key) { return { key: key, members: groups[key] }; });
}

// The unanswered questions of the Primary's own entry, split into the ones it can reply to and the ones from retired senders:
// {blocking, informational}. `familyAwareUnanswered`, `partitionUnanswered` and `filterLiveAskers` over the summary, the descriptors and the app.
function piQuestions(ctx, summary, pending) {
  var home = ctx.home, key = ctx.key;
  var replyState = piReplyState(home, key);
  var descriptors = piDescriptors(home);
  var meshIds = {};
  var resolve = function (wt) {
    if (!Object.prototype.hasOwnProperty.call(meshIds, wt)) {
      var r = JSON.parse(ahHost.piMeshId(wt));
      if (r.unsure) { ah.unable('devswarm-parent-inbox:mesh_id'); r = { id: null }; }
      meshIds[wt] = r.id;
    }
    return meshIds[wt];
  };
  var registryRows = [], archivedKnown = false;
  var ws = (summary && summary.workspaces) || {};
  Object.keys(ws).forEach(function (wid) { registryRows.push({ id: wid, worktreePath: (ws[wid] && ws[wid].worktreePath) || null, sessionId: (ws[wid] && ws[wid].sessionId) || null }); });
  archivedKnown = Array.isArray(summary && summary.archivedRegistryRows);
  if (archivedKnown) summary.archivedRegistryRows.forEach(function (r) { if (r && r.id != null) registryRows.push({ id: r.id, worktreePath: r.worktreePath || null, sessionId: r.sessionId || null }); });
  // familyAwareUnanswered
  var raw = piUnanswered(pending, replyState);
  var seen = {}, rows = [];
  descriptors.concat(registryRows).forEach(function (r) {
    if (!r || r.id == null) return;
    var id = String(r.id);
    if (Object.prototype.hasOwnProperty.call(seen, id)) return;
    seen[id] = true;
    rows.push(r);
  });
  var unanswered = raw;
  if (raw.length && rows.length) {
    var families = piFamilies(rows, resolve);
    var excluded = piRecipientFamily(ctx.primaryId || null, rows);
    var familyByMember = {};
    families.forEach(function (fam) { fam.members.forEach(function (m) { if (m && m.id != null) familyByMember[String(m.id)] = fam; }); });
    unanswered = raw.filter(function (q) {
      if (!q || q.from == null) return true;
      var fam = Object.prototype.hasOwnProperty.call(familyByMember, String(q.from)) ? familyByMember[String(q.from)] : null;
      if (!fam) return true;
      var qTs = piFinite(q.ts) ? q.ts : Infinity;
      for (var i = 0; i < fam.members.length; i++) {
        var m = fam.members[i], mid = m && m.id != null ? String(m.id) : null;
        if (!mid) continue;
        if (Object.prototype.hasOwnProperty.call(excluded, mid)) continue;
        var entry = replyState[mid];
        var last = entry && piFinite(entry.lastReplyTs) ? entry.lastReplyTs : 0;
        if (qTs <= last) return false;
      }
      return true;
    });
  }
  // partitionUnanswered
  var blocking = unanswered.slice(), informational = [];
  if ((descriptors.length || registryRows.length) && archivedKnown) {
    var known = {};
    descriptors.forEach(function (r) { if (r && r.id != null) known[String(r.id).trim()] = true; });
    registryRows.forEach(function (r) { if (r && r.id != null) known[String(r.id).trim()] = true; });
    blocking = []; informational = [];
    unanswered.forEach(function (q) {
      if (!q || q.from == null) { blocking.push(q); return; }
      if (piOwnerRow(q) || Object.prototype.hasOwnProperty.call(known, String(q.from).trim())) blocking.push(q); else informational.push(q);
    });
  }
  // filterLiveAskers
  var byId = {};
  var add = function (r) { if (r && r.id != null && !Object.prototype.hasOwnProperty.call(byId, String(r.id))) byId[String(r.id)] = { id: r.id, worktreePath: r.worktreePath || null, sessionId: r.sessionId || null }; };
  registryRows.forEach(add);
  descriptors.forEach(add);
  var live = blocking.filter(function (q) {
    if (!q || q.from == null) return true;
    if (piOwnerRow(q)) return true; // GH #862: the owner is no workspace: never archived, never held
    var from = String(q.from);
    var row = Object.prototype.hasOwnProperty.call(byId, from) ? byId[from] : null;
    if (!row) return !archivedKnown;
    var wt = piStrField(row.worktreePath), sid = piStrField(row.sessionId);
    if (ah.settings.touched('devswarm_parent.set_held')) ah.unable('devswarm-parent-inbox:held_partitions');
    if (piSafeId(from) && ahHost.piIgnored(from)) return false;
    var archived = false;
    if (wt || true) {
      var mk = JSON.parse(ahHost.piMarker(from, wt, sid));
      if (mk.unsure) ah.unable('devswarm-parent-inbox:marker_unsure'); // an unreadable marker leaves the asker live
      archived = mk.archived === true;
    }
    if (!archived) {
      var a = JSON.parse(ahHost.piApp(from, wt, key, ctx.now));
      if (a.unsure) ah.unable('devswarm-parent-inbox:app_verdict');
      archived = a.archived === true;
    }
    if (!archived) return true;
    var st = sid ? JSON.parse(ahHost.piSessionPid(sid)) : { alive: null };
    if (st.unsure) ah.unable('devswarm-parent-inbox:session_pid');
    return st.unsure || st.alive !== false;
  });
  return { blocking: live, informational: informational };
}

// `buildAwaitingLine(unanswered, titleFor, now, previews)`.
function piAwaitingLine(list, titleFor, now, previews) {
  if (!list.length) return '';
  var oldest = null;
  list.forEach(function (q) { if (q && piFinite(q.ts) && (oldest === null || q.ts < oldest.ts)) oldest = q; });
  if (oldest === null) oldest = list[0];
  var line = text.render(ah.cfg('devswarm_parent.awaiting_head'), { count: list.length });
  if (oldest && piFinite(oldest.ts)) line += text.render(ah.cfg('devswarm_parent.awaiting_oldest'), { m: Math.max(0, Math.floor((now - oldest.ts) / ah.cfgNum('devswarm_prompt.ms_per_minute'))) });
  var who = '';
  var from = oldest && oldest.from != null ? String(oldest.from) : '';
  var t = titleFor(from);
  who = (typeof t === 'string' && t.trim()) ? piTruncate(t.replace(/\s+/g, ' ').trim()) : (from ? piShortId(from) : '');
  var preview = '';
  var rawp = oldest && previews && piFinite(oldest.seq) ? previews[oldest.seq] : null;
  if (typeof rawp === 'string') {
    var clean = rawp.replace(/[\x00-\x1f\x7f-\x9f]+/g, ' ').replace(/\s+/g, ' ').trim();
    if (jx.loneSurrogate(clean)) { ah.unable('devswarm-parent-inbox:preview_surrogate'); clean = hookProc.usv(clean); }
    preview = ahHost.scrubSecrets(clean).slice(0, ah.cfgNum('devswarm_parent.preview_max'));
  }
  if (who || preview) line += text.render(ah.cfg('devswarm_parent.awaiting_who'), { who: who, sep: preview ? (who ? ah.cfg('devswarm_parent.awaiting_sep') : '') : '', preview: preview });
  return line + '\n';
}

// `buildInformationalNote(informational, cli)`.
function piInfoNote(list, cli) {
  if (!list.length) return '';
  var unknown = ah.cfg('devswarm_parent.unknown_sender');
  var ids = [];
  list.forEach(function (q) {
    var v = (q && q.from != null && String(q.from).trim() !== '') ? String(q.from) : unknown;
    if (ids.indexOf(v) < 0) ids.push(v);
  });
  var runnable = ids.filter(function (x) { return x !== unknown; });
  var tail = runnable.length ? text.render(ah.cfg('devswarm_parent.info_tail_runnable'), { cli: cli, id: runnable[0] }) : ah.cfg('devswarm_parent.info_tail_none');
  return text.render(ah.cfg('devswarm_parent.info_note'), { ids: ids.join(', '), tail: tail });
}

// `buildOwnUnreadSegmentBody(...)` with the awaiting line in front.
function piOwnSegment(count, id, urgency, unanswered, informational, titleFor, previews, cli, now) {
  var prefix = ah.cfg(piHigh(urgency) ? 'devswarm_parent.own_prefix_urgent' : 'devswarm_parent.own_prefix');
  var info = piInfoNote(informational, cli);
  var max = ah.cfgNum('devswarm_parent.max_listed');
  var askers = unanswered.slice(0, max).map(function (q) { return (q && q.from != null) ? String(q.from) : ah.cfg('devswarm_parent.asker_unknown'); }).join(', ');
  var extra = unanswered.length > max ? text.render(ah.cfg('devswarm_parent.unread_extra'), { n: unanswered.length - max }) : '';
  var body;
  if (count > 0) {
    body = text.render(ah.cfg('devswarm_parent.own_unread'), { prefix: prefix, count: count, cli: cli, id: id });
    if (unanswered.length > 0) {
      var n = unanswered.length;
      var clause = n <= count
        ? (n === 1 ? ah.cfg('devswarm_parent.q_of_these_one') : text.render(ah.cfg('devswarm_parent.q_of_these_many'), { n: n }))
        : (n === 1 ? ah.cfg('devswarm_parent.q_remain_one') : text.render(ah.cfg('devswarm_parent.q_remain_many'), { n: n }));
      body += text.render(ah.cfg('devswarm_parent.own_reply_clause'), { text: clause, askers: askers, extra: extra, cli: cli });
    }
    body += info;
  } else if (unanswered.length > 0) {
    body = text.render(ah.cfg('devswarm_parent.own_read_unanswered'), { prefix: prefix, n: unanswered.length, askers: askers, extra: extra, cli: cli }) + info;
  } else {
    body = text.render(ah.cfg('devswarm_parent.own_read_all'), { prefix: prefix }) + info;
  }
  return piAwaitingLine(unanswered, titleFor, now, previews) + body;
}

// ---- the project of a Primary in a checkout ---------------------------------------------------------------------------------

// The cause of a deferral for everything the hook would show or do that the engine does not reproduce yet, or null. Everything it reads is
// read before the first write of the turn.
function piDecide(p, opts) {
  piAckWrites = [];
  if (devswarmGate.silent(false, 'devswarm_prompt.parent_setting')) return 'allow';
  // An active Primary. With a working directory the hook resolves the checkout around it; with none it has no project identity either.
  var cwd = jx.isObj(p) && typeof p.cwd === 'string' && p.cwd !== '' ? p.cwd : null;
  var top = null, primaryId = null;
  if (cwd !== null) {
    if (cwd.charAt(0) !== '/') { ah.unable('devswarm-parent-inbox:relative_cwd'); cwd = hookProc.cwd(p); } // resolved against the stand-in directory
    var c = ah.repo.context(cwd);
    if (c.unsure) return piDefer('repo-context');
    if (c.root !== null) {
      var idn = ah.mesh.ident(cwd);
      if (idn.top === null || idn.own === null) return piDefer('identity');
      top = idn.top;
      primaryId = idn.own;
    }
  }
  var home = spawn.osHome();
  if (home === null) return piDefer('home');
  var sid = dpSession(p);
  var tp = jx.isObj(p) && typeof p.transcript_path === 'string' ? p.transcript_path : null;
  if (tp !== null && tp !== '' && tp.charAt(0) !== '/') { ah.unable('devswarm-parent-inbox:relative_transcript'); tp = hookProc.open(p, tp); } // opened against the stand-in directory
  // the seat marker is read before anything is written: a marker still owed a repeat is Node's
  if (sid !== null && dpSeatMarker(home, sid) === 'repeat') return piDefer('seat-marker');
  var now = ah.clock.now();
  var every = ah.settings.num('verify_first.num_repeat_every');
  var repeat = isFinite(every) && every > 0 ? every : 0;
  var ownerRows = [], cronCtl = null, noticeSeg = null, summaryForTitle = null, ownUnanswered = [], ownInfo = [], ownPreviews = {}, syncNotes = null, ownUnread = 0, ownSigBase = '', ownUrgency = null, orphansSeg = null, orphansSig = null, staleRegSeg = null, broadcastRows = null, parked = null, roster = null, key = null, health = null, banner = null, wakeLine = null, driftNotice = null, derived = null;
  if (top !== null) {
    var cli = piCli(opts, home);
    if (cli === null) return piDefer('cli');
    key = ah.mesh.repoKey(top);
    if (key === null) return piDefer('repo-key');
    var dev = piDevswarmDir(home);
    // the ingest daemon: when it is not healthy the hook refreshes the summary from the store (a write), which the engine leaves to Node
    health = JSON.parse(ahHost.ctIngest(key));
    if (health.unsure) { ah.unable('devswarm-parent-inbox:ingest_health'); health = { unsure: false, status: 'healthy' }; } // no ingest banner when the health is unsure
    // when it is not healthy the hook refreshes the summary from the store first; the refresh is written once the turn is settled
    if (health.status !== 'healthy') {
      var dr = JSON.parse(ahHost.piDerive(key, now));
      if (dr.unsure) ah.unable('devswarm-parent-inbox:summary_refresh'); // the summary is not refreshed this turn
      else derived = dr.text;
    }
    var sm = derived !== null ? piParseSummary(derived) : piReadSummary(home, key);
    if (sm.cause) { ah.unable('devswarm-parent-inbox:' + sm.cause.replace(/-/g, '_')); ah.log(ah.cfg('devswarm_parent.defer_log_kind'), sm.cause); sm = {}; } // an empty, invalid or unreadable summary is no summary
    var summary = sm.summary || null;
    summaryForTitle = summary;
    if (summary !== null) {
      if (Array.isArray(summary)) return piDefer('summary-shape'); // a list is not a summary: nothing to show
      var ctx = { home: home, key: key, top: top, primaryId: primaryId, now: now, sid: sid, pluginRoot: gates.pluginRoot(opts), newest: { known: false, value: null } };
      roster = piRoster(ctx, summary);
      // the Primary's own inbound mail, the questions it was asked, and what the summary lists beside the rows
      var own = summary.workspaces && summary.workspaces[primaryId] ? summary.workspaces[primaryId] : summary[primaryId];
      if (own && typeof own === 'object') {
        if (piFinite(own.unread) && own.unread > 0) {
          // the unread count is corrected by this reader's own cursor, found from the hook's process ancestry, which the daemon does not share
          var rd = JSON.parse(ahHost.ctReaders(key, primaryId));
          if (rd.unsure || rd.declared) ah.unable('devswarm-parent-inbox:own_reader'); // the reader-identity correction is not made: the summary count is shown as it is
          ownUnread = own.unread;
          ownSigBase = String(own.cursor) + '/' + String(own.total);
          ownUrgency = own.urgencyMax || null;
        }
        if (Array.isArray(own.pendingQuestions)) {
          ownPreviews = own.pendingQuestionPreviews && typeof own.pendingQuestionPreviews === 'object' ? own.pendingQuestionPreviews : {};
          if (own.pendingQuestions.length) {
            var qs = piQuestions({ home: home, key: key, primaryId: primaryId, now: now }, summary, own.pendingQuestions);
            ownerRows = qs.blocking.filter(piOwnerRow);
            ownUnanswered = qs.blocking.filter(function (q) { return !piOwnerRow(q); });
            ownInfo = qs.informational;
          }
        }
      }
      if (roster.ownExtra > 0) { ownSigBase += '+' + JSON.stringify(roster.ownExtraSig); ownUnread += roster.ownExtra; if (!ownUrgency) ownUrgency = roster.ownExtraUrgency; }
      if (Array.isArray(summary.recent) && summary.recent.length && ahHost.piJev()) ah.unable('devswarm-parent-inbox:broadcast_jev'); // Jev may label the feed: shown unlabelled
      if (roster.rows.length) syncNotes = piSyncNotes({ home: home, key: key }, roster.rows, roster.snapUnreadable, jx.isObj(p) ? p.session_id : undefined);
    }
    noticeSeg = /^[A-Za-z0-9._-]+$/.test(key) ? piNotices(home, key, now) : null;
    if (summary !== null) {
      if (Array.isArray(summary.orphans) && summary.orphans.length) {
        orphansSeg = piIssueSegment(summary.orphans, 'devswarm_parent.orphans_head');
        if (orphansSeg !== null && ah.settings.bool('devswarm_parent.sw_orphans_once') === true) {
          orphansSig = piOrphansSig(summary.orphans);
          if (piOrphansSeen(jx.isObj(p) ? p.session_id : undefined, orphansSig)) {
            orphansSeg = null;
            orphansSig = null;
            ah.metric('devswarm_orphans_warning_suppressed', ['reason', 'seen_this_session']);
            ah.advisory('devswarm_parent_inbox', 'orphans_suppressed_seen');
          }
        }
      }
      if (Array.isArray(summary.staleRegistryPartitions) && summary.staleRegistryPartitions.length) {
        var skipArchived = ah.settings.bool('devswarm_parent.sw_skip_archived') === true;
        var visible = summary.staleRegistryPartitions.filter(function (row) {
          if (!row || row.id == null) return true;
          if (skipArchived) { // GH #508: explicitly archived (the app, or anti-hall's marker with proof the id was not re-created): not named
            var rs = roster && roster.closedRows && Object.prototype.hasOwnProperty.call(roster.closedRows, String(row.id))
              ? piClosedRow({ home: home }, String(row.id), piStrField(row.worktreePath), { archived: false })
              : JSON.parse(ahHost.piRow(String(row.id), piStrField(row.worktreePath), null, key, now));
            if (!rs.unsure && rs.closed === true) { ah.metric('devswarm_archived_child_skipped', ['check', 'stale_registry', 'reason', String(rs.why)]); return false; }
            if (!rs.unsure && rs.marker && rs.why) ah.metric('devswarm_archived_child_kept', ['reason', String(rs.why)]);
          }
          var a = JSON.parse(ahHost.piApp(String(row.id), piStrField(row.worktreePath), key, now));
          if (a.unsure) { ah.unable('devswarm-parent-inbox:stale_reg_app'); return true; } // not provably archived: still listed
          return !a.archived;
        });
        if (visible.length) staleRegSeg = piIssueSegment(visible, skipArchived ? 'devswarm_parent.stale_registry_head_archived' : 'devswarm_parent.stale_registry_head', cli);
      }
      if (Array.isArray(summary.recent) && summary.recent.length) {
        var br = piBroadcastRows(summary.recent, home, jx.isObj(p) ? p.session_id : undefined, now);
        if (br.rows.length) broadcastRows = br;
      }
    }
    if (roster !== null && roster.rows.length) banner = piIngest(health, key, now, sid, tp);
    var wctx = { home: home, key: key, primaryId: primaryId, now: now, sid: sid, p: p, closedRows: roster && roster.closedRows };
    var wlc = piClaudePrimary() ? piLiveChildren(wctx, cwd) : null; // one read of the live children for the wake line and the cron order
    if (wlc !== null) {
      wakeLine = piWakeLine(wctx, cwd, cli, opts, wlc);
      cronCtl = piCronCtl(wctx, wlc);
    }
    driftNotice = piDriftNotice(home, top, primaryId, sid, tp);
    parked = piParked(home, primaryId, cli);
  }
  // The dedupe records are consulted in the order the hook does (the ingest banners come before the override reminder), and the answer
  // is assembled in the order of its segments (`rank`).
  var text0 = ah.cfg('devswarm_prompt.override_reassert');
  var overrideOpts = { sessionId: sid, key: ah.cfg('devswarm_prompt.override_key'), content: text0, transcriptPath: tp, keepaliveTurns: repeat };
  var pending = []; // {kind, rank, o?, text}
  if (noticeSeg !== null) pending.push({ kind: 'plain', rank: ah.cfgNum('devswarm_parent.notice_rank'), text: noticeSeg.text });
  if (banner !== null) {
    if (banner.fault) {
      pending.push({ kind: 'dedupe', rank: 10, o: banner.fault, text: banner.fault.content, onSuppress: function () { piForget(sid, ah.cfg('devswarm_prompt.stale_key')); } });
    } else {
      pending.push({ kind: 'forget', key: ah.cfg('devswarm_prompt.fault_key') });
      if (banner.stale) pending.push({ kind: 'dedupe', rank: 10, o: banner.stale, text: banner.stale.content });
      else pending.push({ kind: 'forget', key: ah.cfg('devswarm_prompt.stale_key') });
    }
  }
  pending.push({ kind: 'dedupe', rank: 0, o: overrideOpts, text: text0 });
  if (wakeLine !== null) pending.push({ kind: wctx.wakeArm ? 'plain' : 'dedupe', rank: 20, o: { sessionId: sid, key: ah.cfg('devswarm_parent.key_wake'), content: wakeLine, transcriptPath: tp, keepaliveTurns: repeat }, text: wakeLine });
  if (cronCtl !== null && cronCtl.text !== null) pending.push({ kind: 'plain', rank: ah.cfgNum('devswarm_parent.cron_ctl_rank'), text: cronCtl.text });
  if (driftNotice !== null) pending.push({ kind: 'dedupe', rank: 50, o: { sessionId: sid, key: ah.cfg('devswarm_parent.key_drift'), content: driftNotice, transcriptPath: tp, keepaliveTurns: ah.cfgNum('devswarm_parent.drift_keepalive') }, text: driftNotice });
  var tableText = null, attention = [], archiveList = [], rows = [];
  if (roster !== null) {
    rows = roster.rows;
    attention = roster.attention;
    archiveList = roster.archiveList;
  }
  var maxRows = ah.cfgNum('devswarm_parent.max_table_rows');
  var tableWrites = [];
  if (rows.length) {
    var appRankOf = function (r) { return piFinite(r.appRank) ? r.appRank : Infinity; };
    rows.sort(function (a, b) {
      return (a.rank - b.rank) || (b.unread - a.unread) || ((appRankOf(a) - appRankOf(b)) || 0) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
    });
    var archivedHidden = 0;
    var hide = String(ah.env.get(ah.cfg('devswarm_parent.env_roster_hide')) || '') !== ah.cfg('devswarm_parent.roster_hide_off');
    var archivedWord = piLabel('archived').label;
    var activeRows = hide ? rows.filter(function (r) { if (r.label === archivedWord) { archivedHidden += 1; return false; } return true; }) : rows;
    var capEnv = ah.env.get(ah.cfg('devswarm_parent.env_roster_max'));
    var capRaw = Number(capEnv === null ? undefined : capEnv);
    var cap = isFinite(capRaw) && capRaw > 0 ? Math.floor(capRaw) : maxRows;
    var capped = activeRows.length > cap;
    var shownRows = capped ? activeRows.slice(0, cap) : activeRows;
    var evicted = capped ? activeRows.slice(cap) : [];
    if (capped) tableWrites.push({ event: 'table-cap', total: activeRows.length, shown: shownRows.length, hidden: activeRows.length - shownRows.length });
    if (shownRows.length) { // no live row: nothing to show (a table of only "+N archived" is not sent)
      tableText = piTable(shownRows, now, capped, activeRows.length - shownRows.length, evicted, archivedHidden, maxRows); // the text names the default cap, as Node's does
      pending.push({ kind: 'dedupe', rank: 60, o: { sessionId: sid, key: 'parent-inbox-table', content: tableText, transcriptPath: tp, keepaliveTurns: repeat, normalize: piNormTable }, text: tableText, after: ah.cfg('devswarm_parent.title_instruction') });
    }
  }
  if (syncNotes !== null) syncNotes.texts.forEach(function (n) { pending.push({ kind: 'plain', rank: n.rank, text: n.text }); });
  var urgentList = attention.filter(function (w) { return piTier(w) === 'urgent'; });
  var normalList = attention.filter(function (w) { return piTier(w) === 'normal'; });
  if (orphansSeg !== null) pending.push({ kind: 'dedupe', rank: 80, o: { sessionId: sid, key: ah.cfg('devswarm_parent.key_orphans'), content: orphansSeg, transcriptPath: tp, keepaliveTurns: ah.cfgNum('devswarm_parent.mesh_issue_keepalive') }, text: orphansSeg });
  if (staleRegSeg !== null) pending.push({ kind: 'dedupe', rank: 90, o: { sessionId: sid, key: ah.cfg('devswarm_parent.key_stale_registry'), content: staleRegSeg, transcriptPath: tp, keepaliveTurns: ah.cfgNum('devswarm_parent.mesh_issue_keepalive') }, text: staleRegSeg });
  if (broadcastRows !== null) pending.push({ kind: 'plain', rank: 100, text: piBroadcastSegment(broadcastRows.rows) });
  var cliPath = top !== null ? piCli(opts, home) : null;
  if (ownerRows.length > 0) pending.push({ kind: 'plain', rank: ah.cfgNum('devswarm_parent.owner_chat_rank'), text: piOwnerSegment(ownerRows, ownPreviews, cliPath) });
  if ((ownUnread > 0 || ownUnanswered.length > 0 || ownInfo.length > 0) && primaryId) {
    var titleFor = function (wid) {
      var row = summaryForTitle && summaryForTitle.workspaces && summaryForTitle.workspaces[wid];
      return (row && row.label) || piReadName(home, wid);
    };
    var ownSigParts = [ownUnread, ownUrgency, ownSigBase].concat(ownUnanswered.concat(ownInfo).map(function (q) { return q ? [q.seq, q.from, q.ts].join(':') : ''; }));
    var ownSig = ah.sha1(JSON.stringify(ownSigParts)); // the unread set (cursor..total of the own row and of every alias row, the questions asked), not the minutes they have waited (#709)
    if (dwUnreadDecide('own', sid, ownSig, now)) pending.push({ kind: 'plain', rank: 110, text: piOwnSegment(ownUnread, primaryId, ownUrgency, ownUnanswered, ownInfo, titleFor, ownPreviews, cliPath, ah.clock.now()) });
    else ah.metric('devswarm_inbox_advisory_suppressed', ['kind', 'own']);
  }
  if (parked !== null) pending.push({ kind: 'plain', rank: 120, text: parked });
  if (urgentList.length) {
    var us = piUrgentSegment(urgentList, home, cliPath);
    pending.push({ kind: 'dedupe', rank: 130, o: { sessionId: sid, key: 'parent-inbox-urgent', content: us, transcriptPath: tp, keepaliveTurns: ah.cfgNum('devswarm_parent.urgent_keepalive') }, text: us });
  }
  if (normalList.length) {
    var ns = piUnreadSegment(normalList, home, cliPath, now);
    pending.push({ kind: 'dedupe', rank: 140, o: { sessionId: sid, key: 'parent-inbox-nudge', content: ns, transcriptPath: tp, normalize: piNormInbox, keepaliveTurns: ah.cfgNum('devswarm_parent.nudge_keepalive') }, text: ns, suppressedLog: normalList.some(function (w) { return w.notDraining; }) });
  }
  if (archiveList.length) pending.push({ kind: 'plain', rank: 150, text: piArchiveSegment(archiveList, cliPath) });
  // GH #744: the escalating order for children idle with no task; a record of an order given earlier whose child is no longer idle counts as acted on
  var idlePlan = null;
  if (roster !== null && idleOrder.enabled() && key && cliPath !== null) {
    idlePlan = idleOrder.plan(ah.cfg('idle_order.kind_workspace'), key, roster.idleCands, now, roster.idleKeep);
    if (idlePlan.due.length) {
      pending.push({ kind: 'plain', rank: 155, text: text.render(ah.cfg('idle_order.msg_workspace'), { n: idlePlan.due.length, list: idleOrder.list(idlePlan.due, 'idle_order.item_ws'), cli: cliPath, id: idlePlan.due[0].id, merged: piMergedTail(idlePlan.due, cliPath) }) });
    }
  }
  // GH #876: working but delivering nothing: a status check first, an order to converge or archive on the repeats (same schedule and cap)
  var stallPlan = null;
  if (roster !== null && idleOrder.stallEnabled() && key && cliPath !== null) {
    stallPlan = idleOrder.plan(ah.cfg('idle_order.kind_stall'), key, roster.stallCands, now, roster.stallKeep);
    var stallFirst = stallPlan.due.filter(function (c) { return stallPlan.next[c.id].count <= 1; });
    var stallAgain = stallPlan.due.filter(function (c) { return stallPlan.next[c.id].count > 1; });
    [[stallFirst, 'idle_order.msg_stall_advise'], [stallAgain, 'idle_order.msg_stall_order']].forEach(function (g) {
      if (g[0].length) pending.push({ kind: 'plain', rank: 156, text: text.render(ah.cfg(g[1]), { n: g[0].length, list: idleOrder.list(g[0], 'idle_order.item_stall'), cli: cliPath, id: g[0][0].id }) });
    });
  }
  // #844 item 4: the flagged children as an order, and the record the parent Stop gate counts (written every turn the roster is read)
  var flagRec = null;
  if (roster !== null && key && cliPath !== null && ah.settings.bool('devswarm_parent.set_roster_orders')) {
    flagRec = { rel: piRel(ah.cfg('devswarm_parent.dir_flags') + '/' + key + '.json'), body: JSON.stringify({ at: now, ws: roster.flagCands }) };
    if (roster.flagCands.length) {
      var fo = piFlagOrder(roster.flagCands, cliPath);
      pending.push({ kind: 'dedupe', rank: 157, o: { sessionId: sid, key: ah.cfg('devswarm_parent.flag_dedupe_key'), content: fo, transcriptPath: tp, keepaliveTurns: ah.cfgNum('devswarm_parent.nudge_keepalive') }, text: fo });
      ah.metric('devswarm_roster_flags', ['action', 'ordered'], roster.flagCands.length);
    }
  }
  // every dedupe record must be decidable before the first write
  var dedupeOn = sid !== null && !dedupe.disabled();
  for (var i = 0; i < pending.length; i++) {
    if (pending[i].kind === 'dedupe' && dedupeOn && !dedupe.canDecide(pending[i].o)) ah.unable('devswarm-parent-inbox:dedupe_undecidable'); // decided on what the engine reads
  }
  ah.commit();
  if (typeof wctx !== 'undefined' && wctx.wakeCtl) ah.state.writeAtomic(wctx.wakeCtl.rel, JSON.stringify(wctx.wakeCtl.rec));
  if (syncNotes !== null) syncNotes.writes.forEach(function (w) { ah.state.writeAtomic(w.rel, JSON.stringify({ at: now, ids: w.ids })); });
  if (broadcastRows !== null && broadcastRows.seen !== null) ah.state.writeAtomic(piBroadcastSeenRel(jx.isObj(p) ? p.session_id : undefined), JSON.stringify({ keys: broadcastRows.seen.slice(-ah.cfgNum('devswarm_parent.broadcast_seen_max')) }));
  if (derived !== null) ah.state.writeAtomic(piRel(ah.cfg('devswarm_role.pg_dir_summaries') + '/' + key + '.json'), derived);
  if (flagRec !== null) ah.state.writeAtomic(flagRec.rel, flagRec.body);
  if (cronCtl !== null && cronCtl.rec !== null) {
    dwCronCtlWrite(sid, cronCtl.rec);
    if (cronCtl.text !== null) ah.metric('devswarm_cron_ctl', ['action', 'delete_ordered']);
  }
  piAckWrites.forEach(function (w) { ah.state.writeAtomic(w.rel, JSON.stringify(w.rec)); }); // the ack command was shown: not again within its window
  if (orphansSig !== null) ah.state.writeAtomic(piOrphansSeenRel(jx.isObj(p) ? p.session_id : undefined), JSON.stringify({ sig: orphansSig, at: now })); // shown once per id set per session
  if (noticeSeg !== null) ah.state.writeAtomic(piRel(ah.cfg('devswarm_parent.dir_notice_cursor') + '/' + key + '.json'), JSON.stringify({ lastSeenId: noticeSeg.lastId })); // shown once, marked seen
  var emitted = [];
  pending.forEach(function (s) {
    if (s.kind === 'forget') { piForget(sid, s.key); return; }
    if (s.kind === 'plain') { emitted.push({ rank: s.rank, text: s.text }); return; }
    var emit = !dedupeOn || dedupe.shouldEmit(s.o);
    if (emit) { emitted.push({ rank: s.rank, text: s.text }); if (s.after) emitted.push({ rank: s.rank, text: s.after }); } else if (s.onSuppress) s.onSuppress();
  });
  var segments = emitted.map(function (e, i) { return { r: e.rank, i: i, t: e.text }; }).sort(function (a, b) { return (a.r - b.r) || (a.i - b.i); }).map(function (e) { return e.t; });
  // the acceptance telemetry and the archive-recommendation records
  tableWrites.forEach(function (w) { ah.state.appendFile(piRel(ah.cfg('devswarm_parent.file_log')), JSON.stringify({ ts: Math.floor(ah.clock.now()), event: w.event, total: w.total, shown: w.shown, hidden: w.hidden }) + '\n'); });
  var totalUnread = attention.reduce(function (s, w) { return s + w.unread; }, 0);
  if (attention.length && totalUnread > 0) {
    var inj = attention.filter(function (w) { return w.unread > 0; }).map(function (w) { return { id: w.id, unread: w.unread, cursor: w.cursor, total: w.total, status: w.status || null }; });
    ah.state.appendFile(piRel(ah.cfg('devswarm_parent.file_log')), JSON.stringify({ ts: Math.floor(ah.clock.now()), event: 'inject', workspaces: inj }) + '\n');
  }
  if (idlePlan !== null) idleOrder.apply(idlePlan);
  if (stallPlan !== null) idleOrder.apply(stallPlan);
  if (roster !== null && roster.stallSinceRel && JSON.stringify(roster.stallSince) !== JSON.stringify(idleOrder.read(roster.stallSinceRel))) ah.state.writeAtomic(roster.stallSinceRel, JSON.stringify({ subjects: roster.stallSince }));
  archiveList.forEach(function (id) { ah.state.writeAtomic(piRel(ah.cfg('devswarm_parent.dir_archive_nudges') + '/' + id + '.json'), JSON.stringify({ lastNudgedAt: now })); });
  if (!segments.length) return 'allow';
  return { advisory: text.advisoryJson(ah.cfg('devswarm_prompt.event'), segments.join(ah.cfg('devswarm_parent.segment_joiner'))) };
}

function decide(p, opts) {
  var quiet = typeof idleGate === 'function' ? idleGate(p) : null;
  return quiet || piDecide(p, opts);
}
