// check = "tasklist-hygiene" (engine-only; PostToolUse and PreToolUse on TaskCreate and TaskUpdate, Claude only: Codex has no task tools
// and no task hook events). Keeps the session task list small, because the harness re-sends the whole list on every turn:
// (1) PostToolUse: a task just marked completed gets an ORDER (done_order.msg_fresh, lib/73-state.js (86-done-order)) to record the outcome in the history
// ledger and delete it; a completed task that stays in the list is ordered again at UserPromptSubmit (task-tracker) and, with taskListEnforce = block, at Stop (task-guard);
// (2) PostToolUse: a created or renamed task whose subject is over handover.taskSubjectMax, or a list with more open tasks than
// handover.taskListBudget, gets one advisory line with the numbers (a state table of the advisory layer, so an unchanged state is not repeated,
// and a subject notice speaks for the calls of tasklist_hygiene.batch_quiet_ms after it);
// (3) PreToolUse: only with handover.taskListEnforce = block, the same two breaches refuse the call instead.
// The open count comes from the transcript (ah.transcript.tasks, variant state); a call not yet in it is added. An unreadable transcript
// leaves the count out (subject length is still judged). Never blocks unless the owner turned that on. Keys and texts: task_guards.toml
// (tasklist_hygiene.*), ctxbudget.toml (ctxbudget.set_h_task_*), advisory.toml.
// (4) The task window (GH #982, guards.taskWindow, on by default): at PreToolUse the list rules are enforced when a task is created or
// changed (subject format `T-<n> [P<0-3>] title`, a free number, the window size, the top priorities in the window, an owner on an
// in-progress task, a blocked task moved to the backlog, no second task of a saved one), each refusal naming the exact form to use; at PostToolUse the
// per-session task store (the full list, task_window.store_dir) mirrors the call and a freed slot orders tasks-reconcile. A call that
// finishes or deletes a task is never refused, and the format is judged only when the call sets a subject, so no existing list can lock.
// The store is read and written under a per-session lock; a create that passes holds its slot (a reservation) until it shows in the live
// list, so parallel creates cannot overfill the window. A store that cannot be read, locked or written runs no store rule (fail-open);
// a task is never ordered deleted unless it was saved first. Keys and texts: task_guards.toml (task_window.*).
'use strict';

// ---- task window (GH #982) ----

function twC(k) { return ah.cfg('task_window.' + k); }
function twR(k, a) { return text.render(twC(k), a || {}); }
function twOn() { return ah.settings.bool('task_window.setting'); }
function twMetric(action) { ah.metric('task_window', ['action', action]); }
function twStates() { return twC('states'); }

// {n, p, title} of a subject in the window form, else null.
function twParse(subject) {
  if (typeof subject !== 'string') return null;
  var m = jx.re('task_window.subject_re').exec(subject);
  return m ? { n: parseInt(m[1], 10), p: parseInt(m[2], 10), title: m[3] } : null;
}

function twIsBacklog(subject) { return typeof subject === 'string' && jx.re('task_window.backlog_re').test(subject); }
// The form two titles are compared in: letter case, repeated spaces and closing punctuation (task_window.title_end_re) do not count.
function twNorm(s) {
  var t = String(s || '').replace(/\s+/g, ' ').trim().toLowerCase();
  return t.replace(jx.re('task_window.title_end_re'), '') || t;
}
function twSubject(n, p, title) { return twR('subject_form', { n: String(n), p: p === null ? twC('p_unknown') : String(p), title: title }); }
// The subject a create loads saved row `it` with. A row without a priority is given the default one: the unknown slot is no valid subject.
function twLoadSubject(it) { return twSubject(it.n, it.p === null ? ah.cfgNum('task_guard.priority_default_rank') : it.p, it.title); }

// The title of a malformed subject (its id and tags removed) and the priority its tag names, if a valid one. A bare leading
// P0-P3 counts as the tag when there is none; one that disagrees with the tag stays in the title.
function twTitleOf(subject, max) {
  var s = String(subject || ''), m = jx.re('task_guard.priority_slot_re').exec(s), p = null;
  if (m && jx.re('task_guard.priority_ok_re', 'i').test(m[1].trim())) p = parseInt(m[1].trim().slice(1), 10);
  var strip = jx.re('task_window.title_strip_re', 'i'), rest = s.replace(strip, ''), bare = jx.re('task_window.bare_priority_re', 'i').exec(rest);
  if (bare && (p === null || p === parseInt(bare[1], 10))) { p = parseInt(bare[1], 10); rest = bare[2].replace(strip, ''); }
  var title = tk.oneLine(rest, max || ah.cfgNum('task_window.title_max'));
  return { title: title, p: p };
}

// The task number a malformed subject carries, else null.
function twCarried(raw) {
  var m = jx.re('task_window.id_re', 'i').exec(String(raw || ''));
  return m === null ? null : parseInt(m[1], 10);
}

// The number a refused create is told to use: the id `own` its subject carries, unless that number was already told for another title,
// else the first free one (`base`), moved past every number told to this session within task_window.hint_ttl_ms. So several creates
// refused in one message get different numbers. `title` is the normalised title the number is told for. The hint is kept under the
// session store lock (parallel hooks); a session without a usable id, or a lock that cannot be taken, gets `own` or `base` as it is.
function twHintN(sid, base, title, own) {
  var lock = sid === '' ? null : twLock(sid);
  if (lock === null) return own !== null && own !== undefined ? own : base;
  try { return twHintHeld(sid, base, title, own); } finally { ah.state.unlock(lock); }
}

// twHintN for a caller that already holds the session store lock.
function twHintHeld(sid, base, title, own) {
  if (sid === '') return own !== null && own !== undefined ? own : base;
  var rel = twR('hint_rel', { sid: sid }), rec = null, now = ah.clock.now();
  try { var raw = ah.state.readText(rel); rec = raw === null ? null : JSON.parse(raw); } catch (e) { rec = null; }
  if (rec === null || typeof rec !== 'object' || typeof rec.n !== 'number' || typeof rec.at !== 'number' || now - rec.at >= ah.cfgNum('task_window.hint_ttl_ms')) rec = { n: 0, told: {} };
  var told = jx.isObj(rec.told) ? rec.told : {}, last = rec.n;
  var free = function (k) { return told[k] === undefined || told[k] === title; };
  var n = own !== null && own !== undefined && free(own) ? own : null;
  // the same title asked again keeps the number it was told
  if (n === null) Object.keys(told).forEach(function (k) { if (n === null && told[k] === title && Number(k) >= base) n = Number(k); });
  if (n === null) {
    n = Math.max(base, last + 1);
    while (!free(n)) n++;
    last = n;
  }
  told[n] = title;
  try { ah.state.writeAtomic(rel, JSON.stringify({ at: now, n: last, told: told })); } catch (e) { /* the number is still told */ }
  return n;
}

// True when no live task other than `ownId` and no unfinished saved row of another title holds number `n`.
function twFreeFor(st, live, n, titles, ownId) {
  var S = twStates(), it = twFind(st, n);
  if (it !== null && [S.done, S.dropped].indexOf(it.state) < 0 && titles.indexOf(twNorm(it.title)) < 0) return false;
  return !(live || []).some(function (t) { var q = twParse(t.content); return q !== null && q.n === n && !tk.isDone(t) && String(t.id) !== ownId; });
}

// The unfinished saved row of exactly one of these titles whose number is free, else null.
function twSavedAs(st, live, titles, ownId) {
  var S = twStates(), out = null;
  st.tasks.forEach(function (it) {
    if (out === null && it.archived !== true && [S.window, S.backlog, S.blocked].indexOf(it.state) >= 0 && titles.indexOf(twNorm(it.title)) >= 0 && twFreeFor(st, live, it.n, titles, ownId)) out = it;
  });
  return out;
}

// The title cut at a word end so the whole subject stays within handover.taskSubjectMax (and task_window.suggest_title_max).
function twFit(title, n, p) {
  var chars = Array.from(title), room = Math.min(ah.cfgNum('task_window.suggest_title_max'), ah.settings.num('ctxbudget.set_h_task_subject') - twSubject(n, p, '').length);
  if (room < 1 || chars.length <= room) return title;
  var head = chars.slice(0, room + 1).join(''), space = head.lastIndexOf(' ');
  var cut = space > 0 ? head.slice(0, space).replace(/\s+$/, '') : chars.slice(0, room).join('');
  // no bracket left open and no dangling separator at the cut
  return cut.replace(jx.re('task_window.cut_tail_re'), '') || cut;
}

// The number, priority and title a suggested subject names for `raw`. The number, in this order: `keep` (a rename keeps the task's own);
// the saved row of the same title; the id the subject carries, when free or its own; the next free number, reserved with `hint`.
function twSuggest(st, live, raw, keep, ownId, hint) {
  var full = twTitleOf(raw, Number.MAX_SAFE_INTEGER), dflt = ah.cfgNum('task_guard.priority_default_rank');
  var p = full.p === null ? dflt : full.p;
  // a rename keeps its own number, priority and title as asked: only a create (or an unnumbered task) reads a saved row
  var titles = [twNorm(full.title)], saved = keep === null ? twSavedAs(st, live, titles, ownId) : null;
  var n = keep;
  if (saved !== null) { n = saved.n; if (saved.p !== null) p = saved.p; }
  if (n === null) {
    var carried = twCarried(raw);
    if (carried !== null && (!twFreeFor(st, live, carried, titles, ownId) || twUsedBefore(st, carried, full.title))) carried = null;
    n = hint(twNextN(st, live), titles[0], carried);
  }
  // a saved title is never shortened: only the whole one loads its row
  var title = saved !== null ? saved.title : twFit(full.title, n, p);
  return { n: n, p: p, title: title, full: full.title, cut: twNorm(title) !== twNorm(full.title) };
}

// The store a create is judged against: this session's, or the predecessor's it is about to adopt.
function twSeen(p, sid, now, live) {
  var sp = twStorePath(p, sid);
  if (sp === null) return null;
  var r = twView(sp, p, sid, live || null);
  if (r === null) return null;
  if (!r.absent) return r.v;
  var a = twResume(sp, p, sid, now);
  return a !== null && a.adopt ? a.adopt : null;
}

// A create under the bare title of exactly one unfinished saved row is that task: it is accepted as written (the harness keeps the
// title) and read as the row's window form, `T-<n> [P<p>] title`. A title that differs in any way is told the form as before.
// The window form such a title stands for, else null: one unfinished row of exactly that title, with a priority, whose number no
// other live task holds.
function twSavedForm(st, live, title) {
  var S = twStates();
  if (st === null) return null;
  var hits = st.tasks.filter(function (it) { return it.archived !== true && it.p !== null && it.title === title && [S.window, S.backlog, S.blocked].indexOf(it.state) >= 0; });
  if (hits.length !== 1 || !twFreeFor(st, live, hits[0].n, [twNorm(title)], '')) return null;
  return twSubject(hits[0].n, hits[0].p, hits[0].title);
}

// Read the live tasks made under a bare saved title as their row's window form: the row holds the task's native id, or (before the
// create is confirmed) is this session's reservation. `bare` keeps the title the harness holds.
function twNameSaved(st, live, session) {
  var S = twStates();
  (live || []).forEach(function (t, i) {
    if (st === null || twParse(t.content) !== null) return;
    var hits = st.tasks.filter(function (it) {
      return it.archived !== true && it.p !== null && it.state !== S.dropped && it.title === t.content && (it.id === String(t.id) || (!it.id && it.reservedBy === session));
    });
    // a copy: the reader's own rows keep the harness's title
    if (hits.length === 1) live[i] = Object.assign({}, t, { bare: t.content, content: twSubject(hits[0].n, hits[0].p, hits[0].title) });
  });
}

// The saved window rows a resumed session has still to load. With `session`, a row this session is creating right now (its reservation
// is fresh) is left out: the creates of one message are judged before the first of them is in the list.
function twUnloaded(st, liveN, session) {
  var S = twStates(), now = ah.clock.now();
  return st.tasks.filter(function (it) {
    if (it.archived === true || it.state !== S.window || liveN[it.n] === true || it.id) return false;
    return !(session !== undefined && it.reservedBy === session && twUnconfirmed(it) && !twExpired(it, now));
  });
}

// A new task before the saved window of a resumed list is loaded is accepted: no list holds these rows, so they wait in the backlog (its
// line counts them, a free slot orders the next one, a create of its exact subject loads one). The note that names them, told by the one
// create that moves them.
function twParkUnloaded(rows, st, now) {
  rows.forEach(function (it) { it.state = twStates().backlog; });
  st.loadToldAt = now;
  twMetric('resume_note');
  return twR('what_drift', { missing: String(rows.length) }) + ' ' + twR('instead_drift', { list: rows.map(function (it) { return twR('drift_quoted', { subject: twLoadSubject(it) }); }).join(twC('drift_sep')) });
}

// The saved row, under another number and without a native id, that already is the task `pr` (the same title), else null: a create loads
// it by its own subject, so this one would be a second task. A row whose create is under way, or never had a result, is none.
function twSavedTwin(st, pr, liveN) {
  var hit = st.tasks.filter(function (it) {
    return it.archived !== true && !it.recoveryStore && !it.id && it.n !== pr.n && !twFinished(it) && liveN[it.n] !== true && !twNeverMade(it) &&
      !(twUnconfirmed(it) && !twExpired(it, ah.clock.now())) && twNorm(it.title) === twNorm(pr.title);
  });
  return hit.length > 0 ? hit[0] : null;
}

// The unfinished saved row of number `n` when no live task holds that number, else null.
function twSavedOnly(st, live, n) {
  var S = twStates(), it = n === null ? null : twFind(st, n);
  if (it === null || [S.done, S.dropped].indexOf(it.state) >= 0) return null;
  return (live || []).some(function (t) { var q = twParse(t.content); return q !== null && q.n === n && !tk.isDone(t); }) ? null : it;
}

// T-1184: only the saved row `it` holds the number the create asked for. That row's own step is named first (an exact create loads a row
// without a native id; a row with one gets the step its exact create would be told), the free number second. A row another create is
// making right now is no load target.
function twDupSaved(st, it, live, session, what, next) {
  var other = twR('instead_dup_next', { next: next }), step = null;
  if (it.id) {
    var as = twLiveAs(st, it, live);
    step = as !== null ? twR('instead_live_as', { n: String(it.n), m: as.m, id: as.id })
      : it.state === twStates().backlog && it.createdBy === session ? twR('instead_existing_waiting', { n: String(it.n) }) : twR('instead_existing', { skill: twC('reconcile_skill') });
    step += ' ' + other;
  } else if (!(twUnconfirmed(it) && !twExpired(it, ah.clock.now()))) {
    step = twR('instead_dup_saved', { subject: twLoadSubject(it) }) + ' ' + other;
  }
  var refusal = twBlock('block_dup', what, step === null ? twR('instead_create', { subject: next }) : step);
  refusal.keepInstead = step !== null; // the saved subject is read in the line itself, whole
  return refusal;
}

function twSid(p) {
  var s = typeof p.session_id === 'string' ? p.session_id : '';
  if (s === '' || s.replace(new RegExp(ah.cfg('taskkit.session_id_unsafe'), 'g'), '') !== s) return '';
  try { return ahHost.tasksStoreSession(ah.home(), s) || s; } catch (e) { return s; }
}

// True for an id the harness gave a task. A create still without a result stands in the transcript under its tool call id: this very
// call and its neighbours of the same message, or a refused one. None of them is a task.
function twNative(id) { return jx.re('task_window.native_id_re').test(String(id)); }

// The session's live task list (finished ones included), or null when it cannot be read exactly. A session without a native list yet is
// read from the transcript, so the creates without a result are left out here.
function twLive(p) {
  var tp = p.transcript_path;
  if (typeof tp !== 'string' || tp === '') return null;
  var r = tk.tasksOf(ah.home(), p.session_id, tp, 'state');
  if (!r || r.unsure || r.unreadable || !Array.isArray(r.tasks)) return null;
  return r.tasks.filter(function (t) { return twNative(t.id); });
}

// {root, rel, sid, pin} of the session's store, or null (no absolute working directory, no project root, no usable session id).
function twStorePath(p, sid) {
  if (sid === '' || typeof p.cwd !== 'string' || p.cwd.charAt(0) !== '/') return null;
  var shared = sid !== p.session_id, root = taskStore.root(p.cwd, sid, shared);
  // GH #1331: a root that is not the home and holds no git entry has no store (the host refuses every write there, state.dead_root)
  if (root !== null && !tk.storeLive(root, ah.home())) { twMetric('dead_root'); return null; }
  return root === null ? null : { root: root, rel: twStoreRel(sid), sid: sid, pin: !shared };
}

function twStoreRel(sid) { return twC('store_dir').join('/') + '/' + sid + '.json'; }

function twNew(sid) { return { format: ah.cfgNum('task_window.store_format'), session: sid, from: '', resumed: false, tasks: [] }; }

// {absent, v} of a store file, or null when it exists but cannot be read exactly (it is then left alone).
function twReadAbs(abs, sid) {
  if (ah.fs.kind(abs) === null) return { absent: true, v: twNew(sid) };
  var size = ah.fs.size(abs), max = ah.cfgNum('task_window.store_max_bytes');
  if (size === null || size > max) { twMetric('store_unreadable'); return null; }
  var raw = ah.fs.readText(abs, max);
  if (raw === null) { twMetric('store_unreadable'); return null; }
  var r = jx.parse(raw);
  if (r.unsure || r.invalid || !jx.isObj(r.v) || r.v.format !== ah.cfgNum('task_window.store_format') || !Array.isArray(r.v.tasks)) { twMetric('store_unreadable'); return null; }
  // a row bound to a tool call id (written before twLive left them out) was never tied to a task: read as a saved row without an id,
  // and saved so by the next caller that writes the store (`adopted`)
  var healed = false;
  r.v.tasks.forEach(function (it) {
    if (!jx.isObj(it) || !it.id || twNative(it.id)) return;
    it.id = '';
    healed = true;
    delete it.reservedAt;
    delete it.reservedBy;
    delete it.reservedIds;
  });
  return { absent: false, v: r.v, adopted: healed };
}

// What one hook call already asked of the git layout (decide clears it): only folder names, never a store's content.
var twSeenDirs = { main: {}, linked: {} };
function twMain(root) { return twSeenDirs.main[root] || (twSeenDirs.main[root] = taskStore.mainCheckout(root)); }
function twLinked(main) { return twSeenDirs.linked[main] || (twSeenDirs.linked[main] = taskStore.linked(main)); }

// The other folders that may hold a store of this same session, written before its store was one: the calling folder, the resumed
// workspace, the home, and every linked worktree of those repositories. The worktrees are looked through once for the store `st`: again
// only when git's list of them changed (`scanned`). `fresh.scan` tells that they were.
function twSplitRoots(p, sid, root, st, fresh) {
  var out = [], mine = ah.fs.realpath(root) || root, layout = twC('git_layout'), done = jx.isObj(st.scanned) ? st.scanned : {};
  var add = function (r) {
    if (r === null) return;
    var at = ah.fs.realpath(r) || r;
    if (at !== mine && out.indexOf(at) < 0) out.push(at);
  };
  var rec = taskStore.resumeRecord(sid), mains = [];
  [root, typeof p.cwd === 'string' && p.cwd.charAt(0) === '/' ? ah.project.repoRoot(p.cwd) : null, rec === null ? null : ah.project.repoRoot(rec.dir)].forEach(function (from) {
    if (from === null) return;
    var main = twMain(from);
    add(from);
    add(main);
    if (mains.indexOf(main) < 0) mains.push(main);
  });
  add(ah.home());
  mains.forEach(function (main) {
    var at = String(ah.fs.mtimeMs(main + '/' + ah.cfg('taskkit.git_entry') + '/' + layout.worktrees_dir));
    if (done[main] === at) return;
    twLinked(main).forEach(add);
    done[main] = at;
    fresh.scan = true;
  });
  st.scanned = done;
  return out;
}

function twFinished(it) { var S = twStates(); return it.state === S.done || it.state === S.dropped; }

// Was the native record of task `id` moved out of the list by the store at `root`, and is it still waiting in that archive?
function twKept(root, sid, id) {
  return id !== '' && (ah.fs.size([root].concat(twC('native_archive_dir'), [sid, id, twC('native_archive_state_file')]).join('/')) || 0) > 0;
}

// The full record of task `id` in that archive, as a path: the file its marker names, or the task's folder while a restore was under way.
function twKeptFile(root, sid, id) {
  var dir = [root].concat(twC('native_archive_dir'), [sid, id]).join('/'), name = ah.fs.readText(dir + '/' + twC('native_archive_state_file'), ah.cfgNum('taskstate.store_file_max_bytes'));
  return name !== null && ah.fs.isFile(dir + '/' + name) ? dir + '/' + name : dir;
}

// Rows whose full record waits in the archive of a merged store (`keptAt`) get it back: the record is copied into this store's archive,
// the row takes its task id again, and the projection restores the task whole. Only a record the projector accepts for the row (same id and
// subject, pending, no owner) whose id nothing else uses; any other row keeps `keptAt`, and twKeptNotes names the path. Under the store
// lock only. True when a row changed.
function twReadopt(st, sp, p, sid, live) {
  if (sid !== p.session_id) return false;
  var max = ah.cfgNum('taskstate.store_file_max_bytes'), changed = false;
  st.tasks.forEach(function (it) {
    var id = String(it.wasId || '');
    if (!it.keptAt || id === '' || it.id || it.archived === true || !twWaiting(it) || it.owner || twUnconfirmed(it)) return;
    if (live.some(function (t) { return String(t.id) === id; }) || twKept(sp.root, sid, id)) return;
    if (st.tasks.some(function (r) { return r !== it && (String(r.id || '') === id || String(r.wasId || '') === id); })) return;
    var raw = ah.fs.isFile(it.keptAt) ? ah.fs.readText(it.keptAt, max) : null, rec = raw === null ? {} : jx.parse(raw).v;
    if (!jx.isObj(rec) || String(rec.id) !== id || rec.subject !== twSubject(it.n, it.p, it.title) || rec.status !== ah.cfg('task_guard.pending_status') || (rec.owner !== undefined && (typeof rec.owner !== 'string' || rec.owner.trim() !== ''))) return;
    var name = ah.path.basename(it.keptAt), dir = twC('native_archive_dir').concat([sid, id]).join('/'), ok = false;
    ah.commit();
    // the marker last: an archive without one is never restored from
    try { ok = ah.state.op(sp.root, 'write', dir + '/' + name, raw) && ah.state.op(sp.root, 'write', dir + '/' + twC('native_archive_state_file'), name); } catch (e) { ok = false; }
    if (!ok) return;
    it.id = id;
    it.createdBy = sid;
    delete it.keptAt;
    delete it.wasId;
    twMetric('readopted');
    changed = true;
  });
  return changed;
}

// The notices that name where the full record of a row is, when it could not be put back: with the order to load the row (`top`), else once
// a create loaded it. A record that is gone is not named.
function twKeptNotes(st, top) {
  var out = [];
  st.tasks.forEach(function (it) {
    if (!it.keptAt || it.archived === true || (it !== top && !it.id)) return;
    if (it.keptTold !== true && ah.fs.kind(it.keptAt) !== null) out.push({ what: twR('what_kept', { n: String(it.n) }), instead: twR('instead_kept', { path: it.keptAt }), keepInstead: true, once: false });
    if (it.id) { delete it.keptAt; delete it.keptTold; } else it.keptTold = true;
  });
  return out;
}

// Row `r` keeps no usable native record here: it is a saved row again, loaded by a create. The id it had stays in `wasId`.
function twDetach(r) {
  var S = twStates();
  if (r.id) r.wasId = String(r.id);
  r.id = '';
  delete r.createdBy;
  if (r.state === S.window) r.state = S.backlog;
}

// The row of `st` that is certainly the task of row `src` of another store, else null. The same native id under the same title,
// or the same number while both are open; or, when one side has no id, the same number and title (but a finished row without
// an id proves nothing about an open one that has one). A row the merge gave another number is known by its old one too (`wasN`), also a finished row it
// archived because an open task has the number. `used`: the rows that came from, or were matched with, that store already.
function twTwin(st, src, used) {
  var id = String(src.id || src.wasId || ''), title = twNorm(src.title), byId = null, byNumber = null;
  st.tasks.forEach(function (r) {
    if ((r.archived === true && r.wasN === undefined) || r.recoveryStore || used.indexOf(r) >= 0) return;
    var rid = String(r.id || r.wasId || ''), bothOpen = !twFinished(r) && !twFinished(src), sameN = r.n === src.n || r.wasN === src.n;
    if (id !== '' && rid === id) {
      if (byId === null && (twNorm(r.title) === title || (bothOpen && sameN))) byId = r;
    } else if (byNumber === null && (id === '' || rid === '') && sameN && twNorm(r.title) === title) {
      if (twFinished(r) === twFinished(src) || (twFinished(r) ? id : rid) === '') byNumber = r;
    }
  });
  return byId || byNumber;
}

// One row of the split store `from` ({root, base: this store's root, sid, top: its highest number, used, again, openOnly}) into `st`. It is joined to its twin
// (twTwin) or added as a row of its own: in doubt both stay. An open row is closed only by a finished twin, never while its task is live or
// its record waits in an archive. `live` null: the list is not known, so no id is judged gone.
function twMergeRow(st, src, live, from) {
  if (!jx.isObj(src) || typeof src.title !== 'string' || typeof src.n !== 'number' || twNeverMade(src)) return;
  var S = twStates(), id = String(src.id || ''), copy = {};
  Object.keys(src).forEach(function (k) { if (['reservedAt', 'reservedBy', 'reservedIds', 'pairAt', 'pairFor'].indexOf(k) < 0) copy[k] = src[k]; });
  var free = function () { return Math.max(twNextN(st, live), from.top + 1); };
  if (src.recoveryStore) {
    if (twFinished(src)) return;
    var twin = st.tasks.filter(function (r) { return from.used.indexOf(r) < 0 && r.recoveryStore === src.recoveryStore && twNorm(r.title) === twNorm(src.title); })[0];
    from.used.push(twin || copy);
    if (twin !== undefined) return;
    if (twFind(st, copy.n) !== null) copy.n = free();
    st.tasks.push(copy);
    return;
  }
  if (src.archived === true) return;
  var liveOf = function (k) { return k === '' ? undefined : (live || []).filter(function (t) { return String(t.id) === k; })[0]; };
  // the archive of `from` keeps the full record of a row that lost its id: such a task is open, whatever an older row says
  var detach = function (r, k) { if (r.id) twDetach(r); r.wasId = k; if (twKept(from.root, from.sid, k)) r.keptAt = twKeptFile(from.root, from.sid, k); };
  var gone = function (k) { return live !== null && k !== '' && liveOf(k) === undefined; };
  var same = twTwin(st, src, from.used), waits = !twFinished(src) && gone(id) && twKept(from.root, from.sid, id);
  if (same !== null && same.archived === true && waits && !from.again) same = null; // open after all, as a row of its own
  if (same !== null) {
    from.used.push(same);
    if (from.again) return; // this store was merged before: what the session did since then stands
    var key = String(src.id || src.wasId || ''), rid = String(same.id || '');
    if (twFinished(same)) {
      if (waits) { same.state = src.state === S.window ? S.backlog : src.state; detach(same, id); }
      return;
    }
    if (twFinished(src)) {
      if (liveOf(rid || key) === undefined && !(twUnconfirmed(same) && !twExpired(same, ah.clock.now())) && !same.keptAt && !twKept(from.base, from.sid, rid)) same.state = src.state;
      return;
    }
    if (rid === '' && id !== '') { if (gone(id)) detach(same, id); else { same.id = id; if (src.createdBy) same.createdBy = src.createdBy; } }
    else if (rid !== '' && rid === id && gone(id) && !twKept(from.base, from.sid, id)) { if (twKept(from.root, from.sid, id)) detach(same, id); }
    else if (rid === id && !same.createdBy && src.createdBy) same.createdBy = src.createdBy;
    if (!same.owner && src.owner) same.owner = src.owner;
    if (src.state === S.blocked && same.state !== S.blocked) { same.state = S.blocked; same.blockedOn = src.blockedOn || same.blockedOn; }
    if (twNorm(same.title) !== twNorm(src.title)) same.otherTitle = src.title;
    return;
  }
  if (from.openOnly && twFinished(src)) return;
  from.used.push(copy);
  // one id never stands on two rows: the row whose title the live task has keeps it, but a finished copy never takes it from its holder
  var holdsId = id === '' ? null : st.tasks.filter(function (r) { return r.archived !== true && !r.recoveryStore && String(r.id || '') === id; })[0] || null;
  if (holdsId !== null) {
    var at = liveOf(id), q = at === undefined ? null : twParse(at.content);
    if (!twFinished(copy) && q !== null && twNorm(q.title) === twNorm(copy.title) && twNorm(q.title) !== twNorm(holdsId.title)) twDetach(holdsId); else twDetach(copy);
  } else if (!twFinished(copy) && gone(id)) detach(copy, id);
  if (!copy.id && copy.state === S.window && st.resumed !== true) copy.state = S.backlog; // no list demands it, so it holds no slot
  var holder = twFind(st, copy.n);
  if (holder !== null) {
    var liveAt = function (r) { var t = liveOf(String(r.id || '')), n = t === undefined ? null : twParse(t.content); return n !== null && n.n === copy.n; };
    var loses = twFinished(copy) || (!twFinished(holder) && (!liveAt(copy) || liveAt(holder))) ? copy : holder;
    if (loses.wasN === undefined) loses.wasN = loses.n;
    if (twFinished(loses)) loses.archived = true;
    else {
      if (gone(String(loses.id || ''))) twDetach(loses);
      loses.n = free();
    }
    twMetric('renumbered');
  }
  st.tasks.push(copy);
}

function twText(st) { return JSON.stringify(st, null, 1) + '\n'; }

// The size of a text as UTF-8, never told too small.
function twBytes(s) { return s.length + 2 * s.replace(/[\x00-\x7f]+/g, '').length; }

// `st` with the rows of `other` merged into it, or null when it would leave no room in the store file (task_window.merge_max_bytes): with
// every row, else with the open ones only (the finished ones stay readable in the other file).
function twJoin(st, other, live, from) {
  var before = JSON.stringify(st), max = ah.cfgNum('task_window.merge_max_bytes');
  from.top = other.tasks.reduce(function (n, it) { return jx.isObj(it) && typeof it.n === 'number' && it.n > n ? it.n : n; }, 0);
  for (var i = 0; i < 2; i++) {
    var out = JSON.parse(before);
    from.used = [];
    from.openOnly = i === 1;
    other.tasks.forEach(function (it) { twMergeRow(out, it, live, from); });
    if (twBytes(twText(out)) <= max) return out;
  }
  return null;
}

// The read store `rd` with every split store of the session merged into it (in memory; the next write saves it). `mergedStores` holds, by
// path, what became of each file ({at: its size and time, state, open}): a file is read again only when it changed, and is left as it is. One
// that cannot be read or does not fit stays apart, and the agent is told once (twApart). `skip` (a predecessor's store is read): the
// folders whose predecessor rows this session has already; without it, a session that has only split stores adopts its predecessor here.
function twMergeSplit(rd, sp, p, sid, live, skip) {
  if (rd === null) return null;
  var seen = jx.isObj(rd.v.mergedStores) ? rd.v.mergedStores : {}, fresh = { scan: false }, found = [];
  var roots = twSplitRoots(p, sid, sp.root, rd.v, fresh), tail = '/' + twStoreRel(sid);
  Object.keys(seen).forEach(function (abs) { var root = abs.slice(0, -tail.length); if (seen[abs].state !== 'merged' && roots.indexOf(root) < 0) roots.push(root); });
  roots.forEach(function (root) {
    var abs = root + tail, size = skip && skip.indexOf(root) >= 0 ? null : ah.fs.size(abs);
    if (size === null) return;
    var at = size + ':' + ah.fs.mtimeMs(abs), had = seen[abs];
    var known = had !== undefined && had.at === at;
    if (known && had.state !== 'unreadable') return;
    var store = twReadAbs(abs, sid);
    if (known && store === null) return; // still unreadable
    found.push({ root: root, abs: abs, at: at, again: had !== undefined && had.state === 'merged', store: store });
  });
  if (fresh.scan) rd.adopted = true;
  if (found.length === 0) return rd;
  var good = found.filter(function (f) { return f.store !== null && !f.store.absent; }), marks = rd.v.scanned;
  if (rd.absent && good.length > 0) {
    var old = taskStore.resumeRecord(sid), has = old === null ? [] : good.filter(function (f) { return f.store.v.from === old.old; }).map(function (f) { return f.root; });
    var res = skip || old === null ? null : twResume(sp, p, sid, ah.clock.now(), has);
    if (res !== null && res.adopt) rd.v = res.adopt;
    good.forEach(function (f) { if (!rd.v.from && f.store.v.from) rd.v.from = f.store.v.from; if (f.store.v.resumed === true) rd.v.resumed = true; });
    rd.absent = false;
  }
  good.forEach(function (f) { if (typeof f.store.v.topN === 'number' && f.store.v.topN > (rd.v.topN || 0)) rd.v.topN = f.store.v.topN; });
  found.forEach(function (f) {
    var ok = good.indexOf(f) >= 0, joined = ok ? twJoin(rd.v, f.store.v, live, { root: f.root, base: sp.root, sid: sid, again: f.again }) : null;
    if (joined !== null) {
      rd.v = joined;
      var all = (Array.isArray(joined.joinedSessions) ? joined.joinedSessions : []).slice();
      (Array.isArray(f.store.v.joinedSessions) ? f.store.v.joinedSessions : []).forEach(function (j) { if (all.indexOf(j) < 0) all.push(j); });
      if (all.length > 0) joined.joinedSessions = all;
    }
    seen[f.abs] = { at: f.at, state: joined !== null ? 'merged' : ok ? 'apart' : 'unreadable', open: ok ? f.store.v.tasks.filter(function (it) { return jx.isObj(it) && it.archived !== true && !twFinished(it); }).length : 0 };
    twMetric(joined !== null ? 'store_merged' : 'store_apart');
  });
  rd.v.mergedStores = seen;
  rd.v.scanned = marks;
  rd.adopted = true;
  return rd;
}

// The split stores that stay apart, as notices: each is told once (`told`, saved with the store).
function twApart(st) {
  var seen = jx.isObj(st.mergedStores) ? st.mergedStores : {};
  return Object.keys(seen).filter(function (abs) { return seen[abs].state !== 'merged' && seen[abs].told !== true; }).map(function (abs) {
    var bad = seen[abs].state === 'unreadable';
    seen[abs].told = true;
    return { what: bad ? twC('what_store_unreadable') : twR('what_store_apart', { open: String(seen[abs].open) }), instead: twR(bad ? 'instead_store_unreadable' : 'instead_store_apart', { path: abs }), keepInstead: true, once: false };
  });
}

// The session's one store as every reader sees it. `skip`: twMergeSplit's.
function twView(sp, p, sid, live, skip) {
  var rd = skip && skip.indexOf(ah.fs.realpath(sp.root) || sp.root) >= 0 ? { absent: true, v: twNew(sid) } : twReadAbs(sp.root + '/' + sp.rel, sid);
  return twMergeSplit(rd, sp, p, sid, live, skip);
}

// Each joining session merges its legacy store once. The source file remains intact.
function twReadStore(sp, p, sid, live) {
  var rd = twView(sp, p, sid, live), own = typeof p.session_id === 'string' ? p.session_id : '';
  if (rd === null || own === sid || own === '') return rd;
  var joined = Array.isArray(rd.v.joinedSessions) ? rd.v.joinedSessions : [];
  if (joined.indexOf(own) >= 0) return rd;
  var legacy = twReadAbs(sp.root + '/' + twC('store_dir').join('/') + '/' + own + '.json', own);
  if (legacy === null || legacy.absent) return rd;
  legacy.v.tasks.forEach(function (it) {
    if (!jx.isObj(it) || twNeverMade(it)) return;
    var same = rd.v.tasks.some(function (r) { return r.n === it.n && twNorm(r.title) === twNorm(it.title) && String(r.id || '') === String(it.id || ''); });
    if (same) return;
    var copy = {};
    Object.keys(it).forEach(function (k) { copy[k] = it[k]; });
    // A legacy store may describe a different native list. Preserve its recovery path, never transfer mutation authority.
    copy.recoveryStore = sp.root + '/' + twC('store_dir').join('/') + '/' + own + '.json';
    delete copy.createdBy;
    delete copy.reservedBy;
    delete copy.reservedIds;
    if (twFind(rd.v, copy.n) !== null) copy.n = twNextN(rd.v, []);
    rd.v.tasks.push(copy);
  });
  joined.push(own);
  rd.v.joinedSessions = joined;
  rd.adopted = true;
  return rd;
}

function twWrite(sp, st) {
  var s = twText(st), ok = false;
  if (twBytes(s) > ah.cfgNum('task_window.store_max_bytes')) { twMetric('store_write_failed'); return false; }
  try { ok = ah.state.op(sp.root, 'write', sp.rel, s); } catch (e) { ok = false; }
  if (!ok) twMetric('store_write_failed');
  else if (sp.pin) taskStore.pin(sp.sid, sp.root);
  return ok;
}

// The per-session store lock: a handle, or null when it cannot be taken (no store rule runs then).
function twLock(sid) {
  var rel = twR('lock_rel', { sid: sid }), wait = ah.cfgNum('task_window.lock_wait_ms');
  var h = ah.state.flock(rel, twC('lock_group'), wait);
  if (h === null) h = ah.state.lock(rel, twC('lock_group'), wait); // this platform has no flock at all
  if (h === null || h === 'busy' || h === 'failed') { twMetric('lock_busy'); return null; }
  return h;
}

function twFind(st, n) {
  for (var i = 0; i < st.tasks.length; i++) if (st.tasks[i].n === n && st.tasks[i].archived !== true) return st.tasks[i];
  return null;
}

function twWaiting(it) { var S = twStates(); return it.state === S.backlog || it.state === S.blocked; }

// True when the confirmed new task `pr` will push one of this session's unowned pending tasks out of the full window.
function twDisplaces(st, pr, open, session) {
  if (!ah.settings.bool('task_window.priority_setting')) return false;
  return open.some(function (t) {
    var q = twParse(t.content), it = q === null ? null : twFind(st, q.n);
    return it !== null && it.state === twStates().window && !twProtected(it, [t], session) && (it.p > pr.p || (it.p === pr.p && it.n > pr.n));
  });
}

// The top task of the backlog that can be worked (not blocked), by priority then number; null when none. `toCreate`: only a row a create
// can load; one with a native id comes back from its archive.
function twTop(st, exceptN, toCreate) {
  var S = twStates(), best = null;
  st.tasks.forEach(function (it) {
    if (it.state !== S.backlog || it.n === exceptN || (toCreate && it.id)) return;
    if (best === null || it.p < best.p || (it.p === best.p && it.n < best.n)) best = it;
  });
  return best;
}

// The waiting rows the reader does not see in the list: a blocked task that is still live there is no backlog on top of it. `liveN` the
// numbers of the live open tasks. A live backlog row counts: it is on its way out.
function twHidden(st, liveN) {
  var S = twStates();
  return st.tasks.filter(function (it) { return twWaiting(it) && !(it.state === S.blocked && it.archived !== true && liveN[it.n] === true); });
}

function twBacklogLine(st, liveN) {
  var waiting = twHidden(st, liveN), byP = {}, counts = [];
  waiting.forEach(function (it) { byP[it.p] = (byP[it.p] || 0) + 1; });
  Object.keys(byP).sort().forEach(function (k) { counts.push(twR('backlog_count', { n: String(byP[k]), p: k })); });
  var top = twTop(st, null);
  var nBlocked = st.tasks.filter(function (it) { return it.state === twStates().blocked; }).length;
  return twR('backlog_line', { n: String(waiting.length), counts: counts.join(twC('backlog_count_sep')), blocked: nBlocked > 0 ? twR('backlog_blocked', { b: String(nBlocked) }) : '', next: top ? twSubject(top.n, top.p, top.title) : twC('backlog_none'), skill: twC('reconcile_skill') });
}

function twNextN(st, live) {
  var max = typeof st.topN === 'number' ? st.topN : 0; // the numbers of the sessions before, finished tasks too
  st.tasks.forEach(function (it) { if (it.archived !== true && it.n > max) max = it.n; });
  (live || []).forEach(function (t) { var pr = twParse(t.content); if (pr && pr.n > max) max = pr.n; });
  return max + 1;
}

// True when `n` is at or below the highest number of the sessions before (topN) and no saved row holds it, nor an archived one of this title:
// a finished task may have had it.
function twUsedBefore(st, n, title) {
  return typeof st.topN === 'number' && n <= st.topN && twFind(st, n) === null && !st.tasks.some(function (r) { return r.n === n && twNorm(r.title) === twNorm(title); });
}

// Mirror the live list into the store: every live task in the window form is in the store with its id; a finished one is done. A
// waiting (backlog or blocked) task keeps its state while it is still live (it is on its way out). True when something changed.
function twSync(st, live, now) {
  var S = twStates(), changed = false, liveNs = {};
  (live || []).forEach(function (t) { var q = twParse(t.content); if (q !== null) liveNs[q.n] = true; });
  (live || []).forEach(function (t) {
    var pr = twParse(t.content);
    if (pr === null) return;
    var it = null, done = tk.isDone(t), id = String(t.id), numbered = twFind(st, pr.n), bound = null, copies = [];
    // T-331: one native id can sit on several rows (a phantom copy, a reused id): the row of the native subject's own number is the task
    st.tasks.forEach(function (r) { if (r.archived !== true && !r.recoveryStore && r.id === id) { bound = r; if (r.n === pr.n) it = r; else copies.push(r); } });
    // a copy of a task whose own row holds its id, at a number no live task carries, is retired: dropped and archived (kept), so it takes
    // no window slot and no projection meets its occupied id
    // (an open row of another task, its id used again, becomes a saved row instead)
    if (it !== null) copies.forEach(function (r) {
      if (liveNs[r.n] === true) return;
      if (!twFinished(r) && twNorm(r.title) !== twNorm(pr.title)) twDetach(r); else { r.state = S.dropped; r.archived = true; twMetric('archived'); }
      changed = true;
    });
    // a row of another number follows its task only onto a free number, and a dropped row is never reopened through an id live elsewhere
    if (it === null && bound !== null && numbered === null && !(bound.state === S.dropped && !done)) it = bound;
    // a row of this number keeps its own native id (its archive restores by it): only an id-less row of the same title is this task
    if (it === null && numbered !== null && !numbered.id && twNorm(numbered.title) === twNorm(pr.title)) it = numbered;
    if (it === null) {
      if (numbered !== null && bound !== null) return; // the id is already bound to a row: never mint a new number for it
      var n = numbered === null ? pr.n : twNextN(st, live);
      st.tasks.push({ n: n, p: pr.p, title: pr.title, state: done ? S.done : S.window, id: id, owner: t.owner || '', blockedOn: '', at: now });
      if (n !== pr.n) twMetric('renumbered');
      return (changed = true);
    }
    if (it.n !== pr.n && !twWaiting(it) && numbered === null) { it.n = pr.n; changed = true; }
    var loading = it.id !== id;
    // A native ID can be reused after deletion, even with the same subject.
    if (it.state === S.dropped || it.id !== id || it.title !== pr.title || it.p !== pr.p) { delete it.createdBy; changed = true; }
    if (it.id !== id) { it.id = id; changed = true; }
    // a saved owner stays when the row is loaded by a create that names none (`ownerKept`), until a task call sets or clears it
    var now0 = String(t.owner || '');
    if (!t.ownerUnknown && now0 === '' && loading && it.owner && !it.ownerKept) { it.ownerKept = true; changed = true; }
    if (!t.ownerUnknown && it.owner !== now0 && !(now0 === '' && it.ownerKept)) { it.owner = now0; changed = true; }
    if (now0 !== '' && it.ownerKept) { delete it.ownerKept; changed = true; }
    if (it.title !== pr.title || it.p !== pr.p) { it.title = pr.title; it.p = pr.p; changed = true; }
    if (done && it.state !== S.done) { it.state = S.done; changed = true; }
    else if (!done && it.n === pr.n && (it.state === S.done || it.state === S.dropped)) { it.state = S.window; changed = true; } // reopened
  });
  return changed;
}

// T-331: {m, id} of the live native task a saved row of task `pr` (its number and title, archived rows included) is bound to under
// another number, else null. That task is updated, never created a second time.
function twLiveAs(st, pr, live) {
  var out = null;
  st.tasks.forEach(function (r) {
    if (out !== null || r.n !== pr.n || !r.id || r.recoveryStore || twNorm(r.title) !== twNorm(pr.title)) return;
    (live || []).forEach(function (t) {
      var q = twParse(t.content);
      if (out === null && String(t.id) === String(r.id) && (q === null || q.n !== pr.n)) out = { m: q === null ? String(t.id) : String(q.n), id: String(t.id) };
    });
  });
  return out;
}

// The numbers of the live open tasks in the window form.
function twLiveNs(open) {
  var out = {};
  open.forEach(function (t) { var pr = twParse(t.content); if (pr) out[pr.n] = true; });
  return out;
}

// The agent rows task coverage reads (null when unreadable): the transcript scan's running agents and the tracker's rows.
function twAgentRows(p) {
  try {
    var tpath = p && typeof p.transcript_path === 'string' ? p.transcript_path : '', scan = null;
    if (tpath !== '') scan = ah.transcript.agents(tpath);
    return tk.coverRows(scan, ah.transcript.trackedAgents(p));
  } catch (e) { return null; }
}

// Whether an agent is running (also true when that cannot be read: missing evidence keeps the advice).
function twAnyAgent(p) {
  var rows = twAgentRows(p);
  return rows === null || rows.some(function (r) { return r.live === true || (r.scanned === true && r.live !== false); });
}

// Live-agent tasks have their own capacity, bounded per owner by the configured exemption.
function twFreeNs(st, open, rows) {
  var S = twStates(), cap = ah.cfgNum('task_window.agent_owned_free_per_owner'), freed = {}, out = {};
  if (!ah.settings.bool('task_window.agent_owned_free_setting') || rows === null || rows === undefined) return out;
  // twFind uses the first non-archived row with this numeric task number.
  var byNumber = Object.create(null);
  st.tasks.forEach(function (it) {
    if (it.archived !== true && typeof it.n === 'number' && byNumber[it.n] === undefined) byNumber[it.n] = it;
  });
  open.forEach(function (t) {
    var pr = twParse(t.content), it = pr === null ? undefined : byNumber[pr.n], o = String(t.owner || '').trim();
    if (pr === null || o === '' || (it !== undefined && it.state === S.blocked)) return;
    var owners = tk.matchingOwners(o, rows).filter(function (r) { return r.live === true && (freed[String(r.id)] || 0) < cap; });
    if (owners.length === 0) return;
    var key = String(owners[0].id);
    freed[key] = (freed[key] || 0) + 1;
    out[pr.n] = true;
  });
  return out;
}

// A reservation without a confirmed native task holds capacity only until its TTL.
function twUnconfirmed(it) { return !it.id && typeof it.reservedAt === 'number'; }

// A row that exists only through a create without a result. A saved row such a create is loading (it is older) is a task all the same.
function twNeverMade(it) { return twUnconfirmed(it) && !(typeof it.at === 'number' && it.at < it.reservedAt); }

function twExpired(it, now) {
  return twUnconfirmed(it) && now - it.reservedAt >= ah.cfgNum('task_window.reserve_ttl_ms');
}

// GH #1277: a pair task (the one task the pair rule orders for an agent that owns none) holds a window slot for task_window.pair_hold_ms,
// ahead of pending unowned work. It never outranks owned or in-progress tasks (those are protected and never ranked).
function twPairHeld(it, now) {
  return typeof it.pairAt === 'number' && !it.owner && now - it.pairAt < ah.cfgNum('task_window.pair_hold_ms');
}

// True when `name` (lower case) stands in `subject` (lower case) as a whole token: not preceded or followed by a character of
// task_window.pair_token_chars (so `worker-1` is not in `worker-10`, nor `ui` in `build`).
function twNamedIn(subject, name) {
  var word = jx.re('task_window.pair_token_chars', 'u'), at = subject.indexOf(name);
  while (at >= 0) {
    var before = at === 0 ? '' : subject.charAt(at - 1), after = subject.charAt(at + name.length);
    if (!word.test(before) && !word.test(after)) return true;
    at = subject.indexOf(name, at + 1);
  }
  return false;
}

// The unpaired agent a create made now is the pair task of (its lower-case name), or null. The unpaired agents are the pair guard's own
// (the shared tk.pair* reading: the same named-agent rules, `#<id>` adoption, owner matching and parked backlog rows), and the create's
// SUBJECT must name one of them as a whole token, so an unrelated create never takes the boost (a description is prose and is never read).
// Several names in the subject: the longest wins. One boost per unpaired agent: held pair rows of the name count against the agents still short.
function twPairNeed(st, open, p, inp, now) {
  if (!ah.settings.bool('task_window.pair_boost_setting') || typeof inp.subject !== 'string') return null;
  var rows = null;
  try { rows = tk.pairRows(p); } catch (e) { ah.unable('task-window:pair_rows'); rows = null; }
  if (rows === null) return null;
  var tasks = tk.pairAdopt(open.concat(tk.pairStoreRows(st, p.session_id)), rows.filter(function (r) { return r.live === true; }));
  var facts = tk.pairFacts(tasks, rows);
  if (facts.f2.length === 0) return null;
  // The winner is the longest whole-token name among ALL live named agents (paired or not), so `lane` never takes a create that names
  // `lane.b`; it boosts only when it is itself unpaired.
  var subject = tk.pairLc(inp.subject), S = twStates(), win = '';
  rows.forEach(function (r) {
    var key = r.live === true ? tk.pairLc(r.name) : '';
    if (key !== '' && key.length > win.length && twNamedIn(subject, key)) win = key;
  });
  if (win === '') return null;
  var mine = null;
  facts.f2.forEach(function (a) { if (mine === null && tk.pairLc(a.name) === win) mine = a; });
  if (mine === null) return null;
  var held = st.tasks.filter(function (it) { return it.archived !== true && it.state === S.window && it.pairFor === win && twPairHeld(it, now); }).length;
  return held < mine.n ? win : null;
}

function twOwnedElsewhere(it, session) {
  return it.createdBy !== session && !(String(it.id || '') === '' && typeof it.reservedBy === 'string');
}

function twBusy(t) {
  return t.ownerUnknown || String(t.owner || '').trim() !== '' || ah.cfg('taskstate.in_progress_statuses').indexOf(tk.statusLc(t)) >= 0;
}

// The saved row names an owner other than the session itself (`main`): after a clear that one works on nothing yet, and such a row would
// hold its slot against every more urgent task (T-1206).
function twLaneOwner(it) {
  var owner = String(it.owner || '').trim();
  return owner !== '' && !jx.re('task_guard.coordinator_owner_re', 'i').test(owner);
}

// Such an owner, kept through the load, counts as busy while its task is live.
function twKeptOwner(it) { return it.ownerKept === true && twLaneOwner(it); }

function twProtected(it, open, session) {
  return twOwnedElsewhere(it, session) || open.some(function (t) { return String(t.id) === String(it.id) && (twBusy(t) || twKeptOwner(it)); });
}

// Protected live tasks retain their slots. Only this session's unowned pending tasks can be displaced.
function twRank(st, open, rows, session, shared) {
  var S = twStates(), free = shared ? {} : twFreeNs(st, open, rows), size = ah.settings.num('task_window.size_setting'), now = ah.clock.now();
  var priority = ah.settings.bool('task_window.priority_setting'), changed = false;
  // The last matching native row wins. Any busy live copy protects the id,
  // but every live copy still counts separately towards occupied slots.
  var byId = Object.create(null), busy = Object.create(null);
  st.tasks.forEach(function (r) {
    if (r.archived !== true && !r.recoveryStore && typeof r.id === 'string') byId[r.id] = r;
  });
  open.forEach(function (t) {
    var id = String(t.id);
    busy[id] = busy[id] === true || !!twBusy(t);
  });
  function protectedRow(it) { return twOwnedElsewhere(it, session) || busy[String(it.id)] === true || (twKeptOwner(it) && busy[String(it.id)] !== undefined); }
  var used = open.filter(function (t) {
    var it = byId[String(t.id)];
    return it === undefined || (protectedRow(it) && free[it.n] !== true);
  }).length;
  var candidates = st.tasks.filter(function (it) {
    if (it.archived === true || twExpired(it, now) || [S.window, S.backlog].indexOf(it.state) < 0) return false;
    if (!protectedRow(it)) return true;
    if (!it.recoveryStore && busy[String(it.id)] !== undefined && it.state !== S.window) { it.state = S.window; changed = true; }
    return false;
  });
  candidates.sort(function (a, b) {
    var pairOrder = Number(twPairHeld(b, now)) - Number(twPairHeld(a, now));
    var reservationOrder = Number(!a.id) - Number(!b.id);
    return pairOrder || reservationOrder || (priority ? a.p - b.p || a.n - b.n : 0);
  });
  candidates.forEach(function (it) {
    var state = free[it.n] === true || used < size || twPairHeld(it, now) ? S.window : S.backlog;
    if (state === S.window && free[it.n] !== true) used++;
    if (it.state !== state) { it.state = state; changed = true; }
  });
  return changed;
}

// The window slots no new task can take: listed tasks that are protected and count against the window.
function twHeld(st, open, rows, session, shared) {
  var free = shared ? {} : twFreeNs(st, open, rows);
  return open.filter(function (t) {
    var q = twParse(t.content), it = q === null ? null : twFind(st, q.n);
    return it === null || (free[it.n] !== true && twProtected(it, [t], session));
  }).length;
}

function twWindowCount(st, open, rows, shared) {
  var S = twStates(), free = shared ? {} : twFreeNs(st, open, rows), now = ah.clock.now();
  return open.filter(function (t) { return twParse(t.content) === null; }).length +
    st.tasks.filter(function (it) { return it.archived !== true && !twExpired(it, now) && it.state === S.window && free[it.n] !== true; }).length;
}

// A finished (done or dropped) row whose number is reused by a different task is archived: kept, never deleted, out of ranking, lookup
// and numbering. True when archived.
function twRetire(st, n, title) {
  var S = twStates(), it = twFind(st, n);
  if (it === null || [S.done, S.dropped].indexOf(it.state) < 0 || twNorm(it.title) === twNorm(title)) return false;
  it.archived = true;
  twMetric('archived');
  return true;
}

// Save task `pr` in the store as `state`. A row of that number holding the SAME task (same title, or the same id) keeps its place and
// changes state; a finished row of another task is archived; a waiting or live row of ANOTHER task is never overwritten (the task gets
// the next free number). Returns {row, changed}; row.n is the number the task is saved under.
function twSaveRow(st, pr, state, extra, now, live) {
  var changed = twRetire(st, pr.n, pr.title), it = twFind(st, pr.n), xid = extra && extra.id ? String(extra.id) : '';
  if (it !== null && twNorm(it.title) !== twNorm(pr.title) && !(xid !== '' && it.id === xid)) {
    var same = null;
    st.tasks.forEach(function (r) { if (r !== it && r.archived !== true && !r.id && twWaiting(r) && twNorm(r.title) === twNorm(pr.title)) same = r; });
    if (same !== null) it = same;
    else { it = null; pr = { n: twNextN(st, live), p: pr.p, title: pr.title }; twMetric('renumbered'); }
  }
  if (it === null) {
    it = { n: pr.n, p: pr.p, title: pr.title, state: state, id: '', owner: '', blockedOn: '', at: now };
    Object.keys(extra || {}).forEach(function (k) { it[k] = extra[k]; });
    st.tasks.push(it);
    twMetric('saved_backlog');
    return { row: it, changed: true };
  }
  if (it.state !== state) { it.state = state; changed = true; }
  if (it.title !== pr.title || it.p !== pr.p) { it.title = pr.title; it.p = pr.p; changed = true; }
  Object.keys(extra || {}).forEach(function (k) { if (it[k] !== extra[k]) { it[k] = extra[k]; changed = true; } });
  if (changed) twMetric('saved_backlog');
  return { row: it, changed: changed };
}

// The resume check of a session with no store yet: the predecessor's store (adopted), or the predecessor's markdown snapshot (to be
// imported by tasks-reconcile). {adopt: store} | {importPath} | null. `has` (optional): the folders whose predecessor store a split store
// of this session was already started from.
function twResume(sp, p, sid, now, has) {
  var rec = taskStore.resumeRecord(sid);
  if (rec === null) return null;
  var dir = rec.dir, old = rec.old;
  var prev = twView({ root: taskStore.pinned(old) || sp.root, rel: twStoreRel(old) }, p, old, null, has || []);
  if (prev !== null && !prev.absent) {
    var S = twStates(), st = twNew(sid);
    st.from = old; st.resumed = true;
    st.topN = prev.v.tasks.reduce(function (n, it) { return jx.isObj(it) && typeof it.n === 'number' && !twNeverMade(it) && it.n > n ? it.n : n; }, typeof prev.v.topN === 'number' ? prev.v.topN : 0);
    prev.v.tasks.forEach(function (it) {
      if (!jx.isObj(it) || twNeverMade(it) || typeof it.n !== 'number' || [S.window, S.backlog, S.blocked].indexOf(it.state) < 0) return;
      // a row without a native id was never loaded into the predecessor's list: it waits in the backlog and is not demanded
      st.tasks.push({ n: it.n, p: it.p, title: it.title, state: it.state === S.window && !it.id ? S.backlog : it.state, id: '', owner: it.owner || '', blockedOn: it.blockedOn || '', at: typeof it.at === 'number' ? it.at : now, keptAt: it.keptAt });
    });
    return { adopt: st };
  }
  var spath = dir + '/' + twC('snapshot_file'), text0 = ah.fs.readText(spath, ah.cfgNum('task_window.snapshot_read_max'));
  if (text0 === null) return null;
  var lines = text0.split('\n'), head = jx.re('task_window.snapshot_heading_re', 'i'), rowRe = jx.re('task_window.snapshot_row_re'), endRe = jx.re('task_window.snapshot_end_re'), inside = false;
  for (var i = 0; i < lines.length; i++) {
    if (!inside) { inside = head.test(lines[i]); continue; }
    if (endRe.test(lines[i])) break;
    if (rowRe.test(lines[i])) return { importPath: spath };
  }
  return null;
}

function twBlock(action, what, instead, extra) { twMetric(action); return { action: action, what: what, instead: instead, extra: extra || [] }; }

// An in-progress update without an owner is told the owner to set (advice): whichever way the rest of the check ends (a blocking update saves its
// row and returns its own notice or nothing), that advice is kept. A refusal stands alone.
function twPre(p, tool, inp) {
  var box = { note: '' }, r = twPreRun(p, tool, inp, box);
  if (box.note === '') return r;
  if (r === null || r === undefined) return { notice: box.note };
  if (r.notice === box.note) return r;
  return typeof r === 'object' && typeof r.notice === 'string' && Object.keys(r).length === 1 ? { notice: box.note + ' ' + r.notice } : r;
}

// A refused second backlog line. The line is rendered from the store, so a finished task it still names is corrected there (T-1184):
// the refusal says how, with the file, when there is one.
function twBacklogRefusal(p, sid, what, instead) {
  var sp = twStorePath(p, sid), path = sp === null ? null : sp.root + '/' + sp.rel;
  if (path === null || ah.fs.kind(path) === null) return twBlock('block_backlog_dup', what, instead);
  var refusal = twBlock('block_backlog_dup', what, instead + ' ' + twR('backlog_correct', { done: twStates().done, path: path }));
  refusal.keepInstead = true; // the path is read in the line itself, whole
  return refusal;
}

// A task the full window moved out is no longer in the list, so the harness cannot finish or delete it (and no PostToolUse follows): its
// saved row is closed here, so it never comes back. {notice} when it was, else null.
function twCloseMoved(p, sid, inp, status) {
  var id = inp.taskId === undefined || inp.taskId === null ? '' : String(inp.taskId), live = twLive(p);
  if (id === '' || live === null || live.some(function (t) { return String(t.id) === id; }) || twStorePath(p, sid) === null) return null;
  var lock = twLock(sid);
  if (lock === null) return null;
  try {
    var sp = twStorePath(p, sid), rd = twReadStore(sp, p, sid, live), S = twStates();
    if (rd === null || rd.absent) return null;
    var rows = rd.v.tasks.filter(function (it) {
      return it.archived !== true && !it.recoveryStore && !twFinished(it) && (it.id ? it.id === id && it.createdBy === p.session_id : it.wasId === id);
    }), row = rows[0];
    if (rows.length === 0) return null;
    // an old id alone names a row only when it never stood for another task
    var other = rd.v.tasks.filter(function (it) { return (it.id === id || it.wasId === id) && rows.indexOf(it) < 0 && twNorm(it.title) !== twNorm(row.title); });
    if (!row.id && other.length > 0) rows = rows.concat(other);
    if (rows.length > 1) return { notice: twR('closed_unsure', { id: id, list: rows.map(function (it) { return twSubject(it.n, it.p, it.title); }).join(twC('drift_sep')) }) };
    row.state = ah.cfg('tasklist_hygiene.delete_trigger').indexOf(status) >= 0 ? S.dropped : S.done;
    ah.commit();
    if (!twWrite(sp, rd.v)) return null;
    twMetric('closed_moved');
    return { notice: twR('closed_moved', { n: String(row.n), state: row.state }) };
  } finally { ah.state.unlock(lock); }
}

// The PreToolUse rules: a refusal {what, instead, extra}, a notice {notice} or null (allow).
function twPreRun(p, tool, inp, box) {
  if (!twOn()) return null;
  var isCreate = tool === ah.cfg('tasklist_hygiene.create_tool'), sid = twSid(p), now = ah.clock.now(), S = twStates();
  var status = typeof inp.status === 'string' ? inp.status.toLowerCase() : '';
  var shrinks = ah.cfg('taskstate.done_statuses').indexOf(status) >= 0 || ah.cfg('tasklist_hygiene.delete_trigger').indexOf(status) >= 0;
  if (!isCreate && shrinks) return twCloseMoved(p, sid, inp, status); // finishing or deleting a task is never refused
  var subject = isCreate ? (typeof inp.subject === 'string' ? inp.subject : '') : (typeof inp.subject === 'string' ? inp.subject : null);
  var live = twLive(p), id = inp.taskId === undefined || inp.taskId === null ? '' : String(inp.taskId);
  if ((live || []).some(function (t) { return twParse(t.content) === null; })) twNameSaved(twSeen(p, sid, now, live), live, p.session_id);
  if (isCreate && subject !== '' && !twIsBacklog(subject) && twParse(subject) === null) {
    var form = twSavedForm(twSeen(p, sid, now, live), live, subject);
    if (form !== null) { subject = form; twMetric('saved_title'); }
  }
  var target = null;
  if (!isCreate && live !== null) live.forEach(function (t) { if (String(t.id) === id) target = t; });
  var backlog = subject !== null && twIsBacklog(subject);
  // the subject form
  if (subject !== null && !backlog && twParse(subject) === null) {
    var st0 = null, sp0 = twStorePath(p, sid);
    if (sp0 !== null) {
      var r0 = twView(sp0, p, sid, live);
      st0 = r0 === null ? null : r0.v;
      // a resumed session numbers on from the predecessor's store it is about to adopt (read only here)
      if (r0 !== null && r0.absent) { var a0 = twResume(sp0, p, sid, now); if (a0 !== null && a0.adopt) st0 = a0.adopt; }
    }
    // a subject within the limit and a real priority: it is ready to paste (a rename keeps the task's own number)
    var base = st0 || twNew(sid), keepN = !isCreate && target !== null ? twParse(target.content) : null;
    var whatFormat = twR('what_format', { subject: tk.oneLine(subject, ah.cfgNum('task_window.title_max')), max: ah.settings.num('ctxbudget.set_h_task_subject') });
    var full = twNorm(twTitleOf(subject, Number.MAX_SAFE_INTEGER).title);
    var s = twSuggest(base, live, subject, keepN !== null ? keepN.n : null, isCreate ? '' : id, function (b, t, own) { return twHintN(sid, b, t, own); });
    var want = twSubject(s.n, s.p, s.title);
    var held = twSavedOnly(base, live, isCreate ? twCarried(subject) : null);
    // T-1184: the number it carries is held only by a saved row: that row's own step first, the free number second
    if (held !== null && twSavedAs(base, live, [full], id) === null) {
      var dup = twDupSaved(base, held, live, p.session_id, whatFormat, want);
      if (s.cut) { dup.instead += twC('instead_desc'); dup.extra = [twR('desc_detail', { title: s.full })]; dup.inline = true; }
      return dup;
    }
    var instead = isCreate ? twR('instead_create', { subject: want }) : twR('instead_rename', { id: id, subject: want });
    var refusal = twBlock('block_format', whatFormat, s.cut ? instead + twC('instead_desc') : instead, s.cut ? [twR('desc_detail', { title: s.full })] : []);
    refusal.inline = true; // the command must be read in the line itself: the whole title only goes to the saved details
    return refusal;
  }
  // a second backlog line
  if (backlog && live !== null) {
    var other = null;
    live.forEach(function (t) { if (String(t.id) !== id && twIsBacklog(t.content) && ah.cfg('taskstate.open_statuses').indexOf(tk.statusLc(t)) >= 0) other = t; });
    // the line the projection keeps is told as such: nothing is left to do about it
    var seen = other === null ? null : twSeen(p, sid, now, live);
    if (seen !== null && other.content === twBacklogLine(seen, twLiveNs(live.filter(tk.isOpen)))) return twBacklogRefusal(p, sid, twR('what_backlog_kept', { id: String(other.id) }), twC('instead_backlog_kept'));
    if (other !== null) return twBacklogRefusal(p, sid, twR('what_backlog_dup', { id: String(other.id) }), twR('instead_backlog_dup', { id: String(other.id) }));
  }
  if (!isCreate && target !== null && twIsBacklog(target.content)) return null; // the backlog line's own updates
  // an in-progress task names its owner
  var ownerNote = '';
  if (!isCreate && ah.settings.bool('task_window.owner_setting') && ah.cfg('taskstate.in_progress_statuses').indexOf(status) >= 0) {
    var given = typeof inp.owner === 'string' ? inp.owner.trim() : '';
    if (given === '' && target !== null && String(target.owner || '').trim() === '' && twAnyAgent(p)) {
      // advice, never a refusal: the update goes through with the owner to set told
      twMetric('advise_owner');
      ownerNote = twR('what_owner', { id: id }) + ' ' + twR('instead_owner', { id: id, owner: twC('owner_hint') });
      box.note = ownerNote;
    }
  }
  var bo = jx.isObj(inp.metadata) && typeof inp.metadata.blockedOn === 'string' ? inp.metadata.blockedOn.trim() : '';
  var blocking = !isCreate && ah.settings.bool('task_window.blocked_setting') && (bo.length >= ah.cfgNum('idle_rule.blocked_on_min') || (Array.isArray(inp.addBlockedBy) && inp.addBlockedBy.length > 0));
  if (!isCreate && !blocking) return ownerNote === '' ? null : { notice: ownerNote };
  if (isCreate && backlog) return null;
  // the rules below need the store
  var sp = twStorePath(p, sid);
  if (sp === null || live === null) return null;
  // a blocking update that cannot be saved (lock timeout, unreadable store) is told to the agent: never silently allowed to be deleted
  var saveFailed = function () {
    var q = target === null ? null : twParse(target.content);
    return twBlock('save_failed', twR('what_save_failed', { n: q === null ? id : String(q.n) }), twR('instead_save_failed', { id: id }));
  };
  var lock = twLock(sid);
  if (lock === null) return blocking && target !== null ? saveFailed() : null;
  try {
    // chosen again under the lock: a call from another folder may have written the session's first store meanwhile
    sp = twStorePath(p, sid) || sp;
    var rd = twReadStore(sp, p, sid, live);
    if (rd === null) return blocking && target !== null ? saveFailed() : null;
    var st = rd.v, dirty = rd.adopted === true;
    if (rd.absent) {
      var res = twResume(sp, p, sid, now);
      if (res !== null && res.adopt) { st = Object.assign(res.adopt, { mergedStores: st.mergedStores, scanned: st.scanned }); dirty = true; twMetric('adopted'); }
      else if (res !== null && res.importPath && isCreate) return twBlock('block_import', twR('what_import', { path: res.importPath }), twR('instead_import', { skill: twC('reconcile_skill') }), [twR('import_detail', { skill: twC('reconcile_skill'), path: res.importPath })]);
    }
    if (twSync(st, live, now)) dirty = true;
    ah.commit();
    if (twReadopt(st, sp, p, sid, live)) dirty = true;
    if (blocking) {
      if (target === null) return null;
      // a call that renames the task saves it under its NEW subject (the number it is about to hold), else under its current one
      var newSub = typeof inp.subject === 'string' ? twParse(inp.subject) : null;
      var tpr = newSub !== null ? newSub : twParse(target.content);
      if (tpr === null) {
        var sg = twSuggest(st, live, typeof inp.subject === 'string' && inp.subject !== '' ? inp.subject : target.content, null, id, function (b, t, own) { return twHintHeld(sid, b, t, own); });
        tpr = { n: sg.n, p: sg.p, title: sg.title };
      }
      var reason = bo !== '' ? bo : inp.addBlockedBy.join(' ');
      // Preserve every owned or in-progress native task and every task without this session's creation proof.
      var agentRows = null;
      try {
        var tpath = p && typeof p.transcript_path === 'string' ? p.transcript_path : '', scan = null;
        if (tpath !== '') scan = ah.transcript.agents(tpath);
        agentRows = tk.coverRows(scan, ah.transcript.trackedAgents(p));
      } catch (e) { agentRows = null; }
      var running = function (st2, ow) { return ah.cfg('taskstate.in_progress_statuses').indexOf(st2) >= 0 && String(ow || '').trim() !== '' && agentRows !== null && tk.attendedOwner(String(ow).trim(), agentRows); };
      var sourceRow = null;
      st.tasks.forEach(function (it) { if (it.archived !== true && !it.recoveryStore && it.id === id) sourceRow = it; });
      var tOwner = typeof inp.owner === 'string' && inp.owner.trim() !== '' ? inp.owner : target.owner;
      if (String(tOwner || '').trim() !== '' || target.ownerUnknown || ah.cfg('taskstate.in_progress_statuses').indexOf(status !== '' ? status : tk.statusLc(target)) >= 0 || twProtected(sourceRow || {}, [target], p.session_id)) { twMetric('blocked_running'); return null; }
      var keep = ah.settings.num('task_window.blocked_keep_setting');
      // the blocked tasks already visible in the live list (not this one): the cap keeps the window readable
      var visible = live.filter(function (t) { var q = twParse(t.content), it = q === null ? null : twFind(st, q.n); return it !== null && it.state === S.blocked && q.n !== tpr.n && !tk.isDone(t) && !running(tk.statusLc(t), t.owner); }), shown = visible.length;
      var saved = twSaveRow(st, tpr, S.blocked, { blockedOn: reason, owner: String(target.owner || ''), id: id }, now, live);
      // a rename leaves the task's old row behind in the window: archive it (kept), the blocked row is the task now
      st.tasks.forEach(function (it) { if (it !== saved.row && it.id === id && it.state === S.window && it.n !== saved.row.n) { it.state = S.dropped; it.archived = true; } });
      var failed = function () { return twBlock('save_failed', twR('what_save_failed', { n: String(saved.row.n) }), twR('instead_save_failed', { id: id })); };
      if (!twWrite(sp, st)) { twMetric('save_unverified'); return failed(); }
      // Verify the saved row while retaining the full native record, including its description and dependency metadata.
      var back = twReadAbs(sp.root + '/' + sp.rel, sid), ok = false;
      if (back !== null && !back.absent) back.v.tasks.forEach(function (it) { if (it.n === saved.row.n && it.archived !== true && it.id === id && it.title === saved.row.title && it.state === S.blocked) ok = true; });
      if (!ok) { twMetric('save_unverified'); return failed(); }
      tpr = { n: saved.row.n, p: saved.row.p, title: saved.row.title };
      if (shown < keep) { twMetric('blocked_kept'); return null; } // saved, and it stays visible
      twMetric('blocked_kept');
      var names = visible.map(function (t) { return twR('moved_item', { n: String(twParse(t.content).n), id: String(t.id) }); }).concat(twR('moved_item', { n: String(tpr.n), id: id }));
      return { notice: twR('what_blocked', { k: String(names.length), list: names.join(twC('backlog_count_sep')) }) + ' ' + twR('instead_blocked', { n: String(tpr.n) }) };
    }
    var pr = twParse(subject), open = live.filter(tk.isOpen), liveN = twLiveNs(open), mine = twFind(st, pr.n);
    var write = function () { if (dirty) twWrite(sp, st); };
    // a finished row of another task holding this number is archived (kept): the new task is saved as itself, never as the old one
    if (mine !== null && twRetire(st, pr.n, pr.title)) { mine = null; dirty = true; }
    // a number taken by another task
    var taken = null, holder = '';
    live.forEach(function (t) { var q = twParse(t.content); if (q && q.n === pr.n && !tk.isDone(t)) { taken = q.title; holder = String(t.id); } });
    if (taken === null && mine !== null && twNorm(mine.title) !== twNorm(pr.title) && [S.done, S.dropped].indexOf(mine.state) < 0) taken = mine.title;
    if (taken !== null && twNorm(taken) === twNorm(pr.title) && holder !== '') { write(); return null; }
    if (taken !== null) {
      write();
      // a LIVE holder is renamed (or the whole list rewritten once); a store-only holder keeps the free-number step
      var dupWhat = twR('what_dup', { n: String(pr.n), other: tk.oneLine(taken, ah.cfgNum('task_window.title_max')) });
      var nextSub = twSubject(twHintHeld(sid, twNextN(st, live), twNorm(pr.title), null), pr.p, pr.title);
      return holder !== '' ? twBlock('block_dup', dupWhat, twR('instead_dup_holder', { holder: holder }), [twR('dup_holder_detail', { next: nextSub })]) : twDupSaved(st, mine, live, p.session_id, dupWhat, nextSub);
    }
    // T-331: a saved row of this task whose native id is live under ANOTHER number: the create would be a second native task of it
    var liveAs = holder === '' ? twLiveAs(st, pr, live) : null;
    if (liveAs !== null) {
      write();
      return twBlock('block_live_as', twR('what_live_as', { n: String(pr.n), m: liveAs.m }), twR('instead_live_as', { n: String(pr.n), m: liveAs.m, id: liveAs.id }));
    }
    // a saved record whose native id is archived or missing
    if (mine !== null && mine.id && holder === '' && twNorm(mine.title) === twNorm(pr.title)) {
      write();
      // displaced by the window and archived whole: the projection restores it, a create would be a second task
      if (mine.state === S.backlog && mine.createdBy === p.session_id) return twBlock('block_dup', twR('what_existing_waiting', { n: String(mine.n) }), twR('instead_existing_waiting', { n: String(mine.n) }));
      return twBlock('block_dup', twR('what_existing', { n: String(mine.n) }), twR('instead_existing', { skill: twC('reconcile_skill') }));
    }
    // the task is saved under another number: that row's own subject loads it
    var twin = mine === null && holder === '' ? twSavedTwin(st, pr, liveN) : null;
    if (twin !== null) {
      write();
      var twinRefusal = twBlock('block_dup', twR('what_saved_twin', { n: String(twin.n) }), twR('instead_dup_saved', { subject: twLoadSubject(twin) }));
      twinRefusal.keepInstead = true; // the saved subject is read in the line itself, whole
      return twinRefusal;
    }
    // a number the sessions before may have used, with no saved row to load: the next free one, and nothing else to do
    if (mine === null && holder === '' && twUsedBefore(st, pr.n, pr.title)) {
      write();
      return twBlock('block_dup', twR('what_used', { n: String(pr.n), top: String(st.topN) }), twR('instead_create', { subject: twSubject(twHintHeld(sid, twNextN(st, live), twNorm(pr.title), null), pr.p, pr.title) }));
    }
    // T-1206: a resumed list still has saved rows to load. A create of one of them loads it; a new task goes through and the rows wait.
    var loadNote = '';
    if (st.resumed === true) {
      // T-331: only a row a create can load counts. A row with a saved native id is loaded while that id is live (under any number); when
      // it is not, the saved-record refusal above takes its create and tasks-reconcile or its archive restores it.
      var missing = twUnloaded(st, liveN, p.session_id), saved0 = twUnloaded(st, liveN);
      if (saved0.length === 0) { st.resumed = false; dirty = true; }
      else if (missing.length > 0 && !saved0.some(function (it) { return it.n === pr.n; })) { loadNote = twParkUnloaded(missing, st, now); dirty = true; }
    }
    var size = ah.settings.num('task_window.size_setting'), agents = twAgentRows(p);
    // a create that loads a saved row follows the load order: it is not told that another row outranks it. A row this session made is
    // ranked into the window by itself; any other one only enters with a create
    var priorTop = mine === null && ah.settings.bool('task_window.priority_setting') ? twTop(st, pr.n) : null;
    // the note that names the saved rows says it for the whole message
    var toldNow = typeof st.loadToldAt === 'number' && now - st.loadToldAt < ah.cfgNum('tasklist_hygiene.batch_quiet_ms');
    var priorityNote = loadNote !== '' ? loadNote : priorTop !== null && priorTop.p < pr.p && !(toldNow && !priorTop.id) ? twR('what_order', { n: String(pr.n), p: String(pr.p), bn: String(priorTop.n), bp: String(priorTop.p) }) + ' ' +
      (twHeld(st, open, agents, p.session_id, sid !== p.session_id) >= size ? twR('instead_order_wait', { bn: String(priorTop.n) })
        : twOwnedElsewhere(priorTop, p.session_id) && !priorTop.id ? twR('instead_order_saved', { subject: twLoadSubject(priorTop) }) : twR('instead_order')) : '';
    if (twRank(st, open, agents, p.session_id, sid !== p.session_id)) dirty = true;
    var count = twWindowCount(st, open, agents, sid !== p.session_id);
    var waitingBlocked = mine !== null && mine.state === S.blocked;
    var reserve = { reservedAt: now, id: '', reservedBy: p.session_id, reservedIds: live.map(function (t) { return String(t.id); }) };
    var pairFor = waitingBlocked ? null : twPairNeed(st, open, p, inp, now);
    if (pairFor !== null) { reserve.pairAt = now; reserve.pairFor = pairFor; twMetric('pair_boost'); }
    // a replay of a held pair create keeps its hold; any other create reusing a waiting row clears a stale one
    else if (!(mine !== null && twPairHeld(mine, now))) { reserve.pairAt = undefined; reserve.pairFor = undefined; }
    var saved = twSaveRow(st, pr, waitingBlocked ? S.blocked : S.window, reserve, now, live);
    twRank(st, open, agents, p.session_id, sid !== p.session_id);
    // A successful backlog save is an advisory: the harness accepts the task and PostToolUse keeps its backlog state.
    if (!twWrite(sp, st)) {
      // GH #1331: a row headed for the window (a free slot) that cannot be saved is let through with the cause told; only a row headed for
      // the backlog, which would be lost, is held, and its text names the failed save rather than a full window
      if (saved.row.state === S.window) { twMetric('save_failed_allowed'); return { notice: twR('what_save_failed_window', { n: String(pr.n), open: String(count), max: String(size) }) + ' ' + twR('instead_save_failed_window') }; }
      return twBlock('block_full_unsaved', twR('what_backlog_unsaved', { n: String(pr.n), open: String(count), max: String(size) }), twR('instead_backlog_unsaved', { n: String(pr.n) }));
    }
    var projectionNotice = ''; // Native displacement waits for a confirmed PostToolUse create.
    if (saved.row.state !== S.window) {
      var back = twReadAbs(sp.root + '/' + sp.rel, sid), kept = false;
      if (back !== null && !back.absent) back.v.tasks.forEach(function (it) { if (it.n === saved.row.n && it.archived !== true && it.title === pr.title && twWaiting(it)) kept = true; });
      if (!kept) { twMetric('save_unverified'); return twBlock('block_full_unsaved', twR('what_backlog_unsaved', { n: String(pr.n), open: String(count), max: String(size) }), twR('instead_backlog_unsaved', { n: String(pr.n) })); }
      twMetric('saved_backlog');
      return { notice: [twR('what_full', { n: String(saved.row.n), k: String(twHidden(st, liveN).length), open: String(Math.min(count, size)), max: String(size) }), (saved.row.state === S.blocked ? twC('full_blocked') : twLaneOwner(saved.row) ? twC('full_owned') : twDisplaces(st, pr, open, p.session_id) ? twC('full_displaces') : twC('full_waits')), twR('instead_full', { n: String(saved.row.n), skill: twC('reconcile_skill') }), twBacklogLine(st, liveN), priorityNote, projectionNotice].filter(Boolean).join(ah.cfg('tasklist_hygiene.join')) };
    }
    twMetric('reserved');
    if (live.some(function (t) { var q = twParse(t.content), it = q === null ? null : twFind(st, q.n); return it !== null && it.state === S.backlog; })) return { notice: [twR('what_ranked', { n: String(pr.n), k: String(twHidden(st, liveN).length) }), twBacklogLine(st, liveN), priorityNote, projectionNotice].filter(Boolean).join(ah.cfg('tasklist_hygiene.join')) };
    var notice = [priorityNote, projectionNotice].filter(Boolean).join(ah.cfg('tasklist_hygiene.join'));
    return notice === '' ? null : { notice: notice };
  } finally { ah.state.unlock(lock); }
}

// Mirror the durable selection into the native list without losing the original native records.
// The host checks saved rows again and takes the native list/task locks before moving anything. Returns what the agent must know, as
// {what, instead, once} (`once`: told one time a session), or null.
function twProject(p, sp, st, live, taker) {
  var S = twStates(), remove = [];
  live.forEach(function (t) {
    var pr = twParse(t.content), it = pr === null ? null : twFind(st, pr.n);
    // a task held under its bare title is never projected out: the host restores only window-form records
    if (t.bare === undefined && it !== null && !twProtected(it, [t], p.session_id) && it.state === S.backlog && it.id === String(t.id) && twNorm(it.title) === twNorm(pr.title)) remove.push({ id: String(t.id), subject: t.content, status: t.status, owner: t.owner || '', ownerUnknown: !!t.ownerUnknown, blockedBy: t.blockedBy || [], blockedOn: t.blockedOn });
  });
  var ns = twLiveNs(live.filter(tk.isOpen)), now = ah.clock.now(), ttl = ah.cfgNum('task_window.reserve_ttl_ms');
  var restore = st.tasks.filter(function (it) { return it.archived !== true && it.createdBy === p.session_id && !!it.id && it.state === S.window && ns[it.n] !== true && !(typeof it.reservedAt === 'number' && now - it.reservedAt < ttl); }).map(function (it) { return { n: it.n, id: String(it.id || ''), subject: twSubject(it.n, it.p, it.title) }; });
  var request = { remove: remove, restore: restore, backlog: twHidden(st, ns).length > 0 ? twBacklogLine(st, ns) : null };
  var failed = { what: twC('what_projection_failed'), instead: twR('instead_projection_failed', { skill: twC('reconcile_skill') }), once: false };
  try {
    var result = JSON.parse(ahHost.tasksProjectNative(ah.home(), p.session_id, sp.root + '/' + sp.rel, JSON.stringify(request)));
    if (result.ok !== true) { twMetric('projection_failed'); return result.foreign_store === true ? { what: twC('what_projection_foreign'), instead: twC('instead_projection_foreign'), once: true } : failed; }
    var changed = false;
    (result.restored || []).forEach(function (r) { var it = twFind(st, r.n); if (it !== null && it.id !== String(r.id)) { it.id = String(r.id); changed = true; } });
    if (changed && !twWrite(sp, st)) return failed;
    // a task that left the list keeps no usable id: an update of it answers "not found"
    var gone = (result.removed || []).map(String), moved = remove.filter(function (r) { return gone.indexOf(r.id) >= 0; });
    if (moved.length === 0) return null;
    var numbers = moved.map(function (r) { return twParse(r.subject).n; });
    var by = taker !== null && numbers.indexOf(taker) < 0 ? twR('moved_by', { n: String(taker) }) : '';
    return { what: twR('what_moved', { list: moved.map(function (r) { return twR('moved_item', { n: String(twParse(r.subject).n), id: r.id }); }).join(twC('backlog_count_sep')), by: by }), instead: twC('instead_moved'), once: false };
  }
  catch (e) { twMetric('projection_failed'); return failed; }
}

// Creation proof comes only from this session's successful tool response and the exact live native record.
function twConfirmCreate(st, p, tool, inp, live) {
  if (tool !== ah.cfg('tasklist_hygiene.create_tool')) return false;
  var response = jx.isObj(p.tool_response) ? p.tool_response : null;
  var task = response !== null && jx.isObj(response.task) ? response.task : null;
  if (task === null || task.id === undefined || task.id === null || task.subject !== inp.subject) return false;
  var id = String(task.id), mine = live.filter(function (t) { return String(t.id) === id && (t.bare || t.content) === task.subject; })[0];
  var confirmed = mine !== undefined;
  var pr = confirmed ? twParse(mine.content) : null, it = pr === null ? null : twFind(st, pr.n);
  if (!confirmed || id === '' || it === null || it.id !== id || twNorm(it.title) !== twNorm(pr.title)) return false;
  if (it.reservedBy !== p.session_id || typeof it.reservedAt !== 'number' || ah.clock.now() - it.reservedAt >= ah.cfgNum('task_window.reserve_ttl_ms') || !Array.isArray(it.reservedIds) || it.reservedIds.indexOf(id) >= 0) return false;
  if (it.createdBy === p.session_id) return false;
  it.createdBy = p.session_id;
  delete it.reservedAt;
  delete it.reservedBy;
  delete it.reservedIds;
  return true;
}

// The PostToolUse side: mirror the call into the store (what the agent must know of it goes to `notices`, twProject's shape); the slot-free order text when a window task was finished or deleted while the
// backlog holds tasks ('' otherwise).
function twPost(p, tool, inp, notices) {
  if (!twOn()) return '';
  var sid = twSid(p), sp = twStorePath(p, sid), live = twLive(p);
  if (sp === null || live === null) return '';
  var S = twStates(), now = ah.clock.now(), status = typeof inp.status === 'string' ? inp.status.toLowerCase() : '';
  var id = inp.taskId === undefined || inp.taskId === null ? '' : String(inp.taskId);
  var lock = twLock(sid);
  if (lock === null) return '';
  try {
    sp = twStorePath(p, sid) || sp;
    var rd = twReadStore(sp, p, sid, live);
    if (rd === null) return '';
    var st = rd.v, prior = {};
    twNameSaved(st, live, p.session_id);
    st.tasks.forEach(function (it) { if (it.id) prior[it.id] = it.state; });
    var dirty = twSync(st, live, now) || rd.adopted === true, freed = false;
    if (twConfirmCreate(st, p, tool, inp, live)) dirty = true;
    if (tool === ah.cfg('tasklist_hygiene.update_tool') && typeof inp.owner === 'string' && inp.owner.trim() === '') {
      st.tasks.forEach(function (it) { if (it.id === id && it.ownerKept) { it.owner = ''; delete it.ownerKept; dirty = true; } });
    }
    if (tool === ah.cfg('tasklist_hygiene.update_tool') && id !== '') {
      // a kept blocked task that is worked again (in progress, or its blockedOn cleared) is a window task once more
      var cleared = jx.isObj(inp.metadata) && typeof inp.metadata.blockedOn === 'string' && inp.metadata.blockedOn.trim() === '';
      if (cleared || ah.cfg('taskstate.in_progress_statuses').indexOf(status) >= 0) {
        st.tasks.forEach(function (it) { if (it.id === id && it.state === S.blocked) { it.state = S.window; it.blockedOn = ''; dirty = true; } });
      }
      if (ah.cfg('tasklist_hygiene.delete_trigger').indexOf(status) >= 0) {
        st.tasks.forEach(function (it) {
          if (it.archived === true || it.recoveryStore || it.id !== id || [S.window, S.backlog, S.blocked].indexOf(it.state) < 0) return;
          freed = freed || it.state === S.window;
          it.state = S.dropped;
          dirty = true;
        });
      } else if (ah.cfg('taskstate.done_statuses').indexOf(status) >= 0) freed = prior[id] === S.window;
    }
    var open = live.filter(tk.isOpen), agents = twAgentRows(p), shared = sid !== p.session_id;
    if (twReadopt(st, sp, p, sid, live)) dirty = true;
    if (twRank(st, open, agents, p.session_id, shared)) dirty = true;
    // a list over the window has no free slot after one task less
    var top = freed && twWindowCount(st, open, agents, shared) < ah.settings.num('task_window.size_setting') ? twTop(st, null, true) : null;
    twKeptNotes(st, top).forEach(function (n) { dirty = true; notices.push(n); });
    if (rd.absent && st.tasks.length === 0) return ''; // nothing to keep yet
    ah.commit();
    var apart = twApart(st);
    if (apart.length > 0) { dirty = true; apart.forEach(function (n) { notices.push(n); }); }
    if (dirty && !twWrite(sp, st)) { notices.push({ what: twC('what_projection_failed'), instead: twR('instead_projection_failed', { skill: twC('reconcile_skill') }), once: false }); return ''; }
    var made = tool === ah.cfg('tasklist_hygiene.create_tool') ? twParse(inp.subject) : null;
    var projectionNotice = twProject(p, sp, st, live, made === null ? null : made.n);
    if (projectionNotice !== null) notices.push(projectionNotice);
    if (top === null) return '';
    twMetric('slot_free');
    return twLoadSubject(top);
  } finally { ah.state.unlock(lock); }
}

function thLen(s) { return Array.from(String(s)).length; }

// Open tasks of the session's list, not counting finished ones; null when the transcript cannot be read exactly.
function thLive(p) {
  var tp = p.transcript_path;
  if (typeof tp !== 'string' || tp === '') return null;
  var r = tk.tasksOf(ah.home(), p.session_id, tp, 'state');
  if (!r || r.unsure || r.unreadable || !Array.isArray(r.tasks)) return null;
  var done = cb.c('ctxbudget.hb_done_statuses'), self = typeof p.tool_use_id === 'string' ? p.tool_use_id : '';
  // this create itself may already stand in the transcript under its tool call id: it is counted by the caller
  return r.tasks.filter(function (t) { return done.indexOf(String(t.status)) < 0 && (self === '' || String(t.id) !== self); });
}

// True for a create that loads a saved row under its own title: the guard orders that subject word for word, so its length is no breach.
// After the call (`pre` false) the row of a new task is there too: only a row older than the call's reservation was saved before.
function thLoads(p, tool, subject, pre) {
  if (tool !== ah.cfg('tasklist_hygiene.create_tool') || !twOn()) return false;
  var S = twStates(), st = twSeen(p, twSid(p), ah.clock.now());
  if (st === null) return false;
  var pr = twParse(subject) || twParse(twSavedForm(st, [], subject)), it = pr === null ? null : twFind(st, pr.n);
  if (it === null || twNorm(it.title) !== twNorm(pr.title) || [S.window, S.backlog, S.blocked].indexOf(it.state) < 0) return false;
  return pre || (typeof it.reservedAt === 'number' && it.at < it.reservedAt);
}

// The breaches of the call as {sub, subMax, open, budget}; a field is null when not breached or not known.
function thBreach(p, tool, pre) {
  var inp = jx.isObj(p.tool_input) ? p.tool_input : {};
  var out = { sub: null, open: null }, subject = inp.subject;
  var subMax = ah.settings.num('ctxbudget.set_h_task_subject'), budget = ah.settings.num('ctxbudget.set_h_task_budget');
  out.subMax = subMax; out.budget = budget;
  // the backlog line has its own form, written by the guard: no length limit applies to it
  if (typeof subject === 'string' && thLen(subject) > subMax && !twIsBacklog(subject) && !thLoads(p, tool, subject, pre)) out.sub = thLen(subject);
  // with the task window on, its size is the open-task limit (enforced at PreToolUse), not handover.taskListBudget
  if (tool === ah.cfg('tasklist_hygiene.create_tool') && !twOn()) {
    var live = thLive(p);
    if (live !== null) {
      var has = !pre && typeof subject === 'string' && live.some(function (t) { return t.content === subject; });
      var n = live.length + (has ? 0 : 1);
      if (n > budget) out.open = n;
    }
  }
  return out;
}

function thCompose(b) {
  var parts = [];
  if (b.sub !== null) parts.push(text.render(ah.cfg('tasklist_hygiene.msg_subject'), { n: b.sub, max: b.subMax }));
  if (b.open !== null) parts.push(text.render(ah.cfg('tasklist_hygiene.msg_open'), { n: b.open, max: b.budget }));
  return parts.join(ah.cfg('tasklist_hygiene.join'));
}

// The advisory line of breach `b` when it is to be told now, else ''. The lengths of one message's subjects all differ, so their text says
// nothing new: a subject breach is told once in tasklist_hygiene.batch_quiet_ms. Under the session store lock, as the hooks of one message
// may run at the same time.
function thTell(b, sid, storeSid) {
  if (thCompose(b) === '') return '';
  var kind = ah.cfg('advisory.kind_tasklist_budget'), lock = storeSid === '' ? null : twLock(storeSid);
  try {
    var last = adv.entry(adv.load(sid), kind);
    if (last.n > 0 && ah.clock.now() - last.t < ah.cfgNum('tasklist_hygiene.batch_quiet_ms')) b.sub = null;
    var content = thCompose(b), d = content === '' ? null : adv.decide(kind, sid, content);
    if (d === null || !d.emit) return '';
    ah.commit();
    adv.commit(d);
    return content;
  } finally { if (lock !== null) ah.state.unlock(lock); }
}

function decide(p, opts, event) {
  if (!jx.isObj(p) || (event !== 'PostToolUse' && event !== 'PreToolUse')) return 'allow';
  twSeenDirs = { main: {}, linked: {} };
  var tool = p.tool_name;
  if (tool !== ah.cfg('tasklist_hygiene.create_tool') && tool !== ah.cfg('tasklist_hygiene.update_tool')) return 'allow';
  var guard = ah.cfg('tasklist_hygiene.guard_name');
  if (ah.settings.skipped(guard)) return 'allow';
  var mode = ah.settings.enum('ctxbudget.set_h_task_enforce');
  var inp = jx.isObj(p.tool_input) ? p.tool_input : {};
  var sid = typeof p.session_id === 'string' ? p.session_id : '';
  if (event === 'PreToolUse') {
    dord.view(sid); // T-1180: the first sight of the list, before this call can complete anything in it
    // a subject over the limit by no more than tasklist_hygiene.subject_slack characters is advice (the PostToolUse line), never a refusal
    var br = mode === 'block' ? thBreach(p, tool, true) : null;
    if (br !== null && br.sub !== null && br.sub - br.subMax <= ah.cfgNum('tasklist_hygiene.subject_slack')) { br.sub = null; ah.metric('task_window', ['action', 'advise_subject']); }
    var bp = br !== null ? thCompose(br) : '';
    if (bp !== '') {
      var reason = text.message('block', guard, { what: bp, instead: ah.cfg('tasklist_hygiene.instead_block') }, sid);
      return { exact: { code: 2, out: text.blockJson(reason), err: '' } };
    }
    var tw = twPre(p, tool, inp);
    // GH #1331: the stamp the pair guard reads: a create refused because its task could not be saved sets it (for the agent it names); any
    // other create (let through, or refused for its form, owner, duplicate...) clears it, so only a save failure ever buys the exemption
    if (tool === ah.cfg('tasklist_hygiene.create_tool') && twOn()) {
      if (tw !== null && !tw.notice && ah.cfg('task_window.refused_actions').indexOf(tw.action) >= 0) tk.refusedSet(p.session_id, typeof inp.owner === 'string' ? inp.owner : '');
      else tk.refusedClear(p.session_id);
    }
    if (tw !== null && tw.notice) return { advisory: text.advisoryJson('PreToolUse', tw.notice) };
    if (tw !== null) {
      var twReason = text.message('block', guard, { what: tw.what, instead: tw.instead, keepInstead: tw.keepInstead, extra: tw.extra, details: tw.extra.length > 0 && !tw.inline, detailsKey: ah.sha1(JSON.stringify(tw)).slice(0, ah.cfgNum('task_window.details_hash_chars')) }, sid);
      return { exact: { code: 2, out: text.blockJson(twReason), err: '' } };
    }
    return 'allow';
  }
  var whats = [], instead = '', doneNote = false, mk = ah.cfg('metric.tasklist_hygiene').advisory_kind;
  var orderOn = dord.on(), orderLine = '', taskId = inp.taskId === undefined || inp.taskId === null ? '' : String(inp.taskId);
  // T-1180: what this session (its subagents' calls too) creates, updates or completes is marked, whatever else this check decides
  var made = tool === ah.cfg('tasklist_hygiene.create_tool') ? (jx.isObj(p.tool_response) && jx.isObj(p.tool_response.task) ? p.tool_response.task.id : undefined) : taskId;
  dord.view(sid, tool === ah.cfg('tasklist_hygiene.update_tool') && ah.cfg('tasklist_hygiene.done_trigger').indexOf(String(inp.status)) >= 0 ? taskId : undefined,
    made === undefined || made === null ? '' : String(made), tool === ah.cfg('tasklist_hygiene.create_tool'));
  if (tool === ah.cfg('tasklist_hygiene.update_tool') && ah.cfg('tasklist_hygiene.delete_trigger').indexOf(String(inp.status)) >= 0) {
    ah.advisory(mk, ah.cfg('tasklist_hygiene.event_deleted'));
    if (orderOn && taskId !== '') dord.forget(sid, taskId); // an ordered task that is deleted: the order was followed
  }
  var isDone = tool === ah.cfg('tasklist_hygiene.update_tool') && ah.settings.bool('ctxbudget.set_h_task_done_note') && ah.cfg('tasklist_hygiene.done_trigger').indexOf(String(inp.status)) >= 0;
  // a subagent's list is the spawner's: its done task gets no delete order and no done tip (only those; the block, the budget line and
  // the deleted count above still apply)
  if (isDone && ah.cfg('tasklist_hygiene.skip_subagent') === true && coordinator.subagentByPayload(p)) {
    ah.advisory(mk, ah.cfg('tasklist_hygiene.event_subagent_skipped'));
    isDone = false;
  }
  if (isDone) {
    var id = taskId;
    ah.advisory(mk, ah.cfg('tasklist_hygiene.event_nudge'));
    // the completion line is an order (GH #762), recorded so a task left in the list is ordered again on the schedule; when the record
    // cannot be saved (or the switch is off) the one-shot tip is what is left
    if (orderOn && id !== '') orderLine = dord.fresh(sid, id, ah.clock.now(), p);
    // a task the gate refuses (another owner's, or the list is ambiguous or unreadable) gets neither the order nor the delete tip
    var refused = orderOn && id !== '' && orderLine === '' && !dord.orderable(sid, id, dord.ownNames(p));
    if (orderLine === '' && !refused) {
      whats.push(text.render(ah.cfg('tasklist_hygiene.msg_done'), { id: id }));
      instead = ah.cfg('tasklist_hygiene.instead_done');
      doneNote = true;
    }
  }
  if (mode !== 'off') {
    var content = thTell(thBreach(p, tool, false), sid, twSid(p));
    if (content !== '') { whats.push(content); if (instead === '') instead = ah.cfg('tasklist_hygiene.instead_budget'); }
  }
  // the task window: the store mirrors the call; a freed slot with a waiting backlog orders tasks-reconcile, folded into the done order
  // when there is one (one order per message)
  var notices = [], next = twPost(p, tool, inp, notices);
  if (next !== '') {
    var slot = { skill: twC('reconcile_skill'), next: next };
    if (orderLine !== '') orderLine += twR('slot_free_then', slot);
    else orderLine = text.message('order', guard, { what: twR('slot_free', slot) }, sid);
  }
  // each notice is its own message: it has its own action, which the tip below would replace
  var told = notices.filter(function (n) {
    if (!n.once) return true;
    var once = adv.decide(ah.cfg('advisory.kind_tasklist_foreign'), sid, n.what);
    if (once.emit) { ah.commit(); adv.commit(once); }
    return once.emit;
  }).map(function (n) { return text.message('tip', guard, { what: n.what, instead: n.instead, keepInstead: n.keepInstead }, sid); });
  if (whats.length === 0 && orderLine === '' && told.length === 0) return 'allow';
  var tip = whats.length === 0 ? '' : text.message('tip', guard, { what: whats.join(ah.cfg('tasklist_hygiene.join')), instead: instead, extra: doneNote ? [ah.cfg('tasklist_hygiene.detail_done')] : [], details: doneNote }, sid);
  return { advisory: text.advisoryJson('PostToolUse', [orderLine].concat(told, [tip]).filter(function (x) { return x !== ''; }).join(ah.cfg('tasklist_hygiene.order_joiner'))) };
}
