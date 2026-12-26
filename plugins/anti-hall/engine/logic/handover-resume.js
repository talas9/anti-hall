// check = "handover-resume" (SessionStart). Points a fresh or compacted session at the newest handover of the project with git facts
// measured now, a note when the session that wrote it kept running, and the PreCompact snapshot when one exists; reports the lack of a
// handover on a clear or a compaction. A relative working directory resolves against the stand-in directory and a repository root the host
// cannot settle is read as the directory itself (both counted). Mirrors hooks/handover-resume.js and lib/handover-find.js
// (lib/73-state.js (73-handover)). Keys and texts: codex_handover.toml (codex_handover.*).
'use strict';

function hrR(k, a) { return text.render(ah.cfg(k), a || {}); }
function hrC(k) { return ah.cfg(k); }

function hrIndexOutcome(root, date, sid, seq) {
  var raw = ah.fs.readText(root + '/' + hrC('codex_handover.index_file'));
  if (raw === null) return '';
  var want = hrC('codex_handover.index_seq_prefix') + seq, fallback = '', lines = raw.split('\n');
  for (var i = 0; i < lines.length; i++) {
    if (lines[i].indexOf(date) === -1 || lines[i].indexOf(sid) === -1) continue;
    var parts = lines[i].split(hrC('codex_handover.index_sep')).map(function (s) { return s.trim(); });
    if (parts.length >= 4 && parts[3]) {
      if (parts[2] === want) return parts[3];
      fallback = parts[3];
    }
  }
  return fallback;
}

function hrGit(cwd, args) {
  var r = ah.exec(hrC('codex_handover.git_binary'), args, { cwd: cwd, timeoutMs: ah.cfgNum('codex_handover.resume_git_timeout_ms') });
  return r === null || r.status !== 0 || r.truncated ? null : r.stdout;
}

function hrFreshness(cwd, sinceMs) {
  var head = hrGit(cwd, hrC('codex_handover.argv_head'));
  if (head === null) return '';
  var at = String(Math.floor(sinceMs / 1000));
  var since = hrGit(cwd, hrC('codex_handover.argv_count').map(function (a) { return a.split('{since}').join(at); }));
  var status = hrGit(cwd, hrC('codex_handover.argv_porcelain'));
  return hrR('codex_handover.resume_freshness', {
    head: head.trim(), commits: since === null ? '?' : String(parseInt(since, 10) || 0),
    dirty: status === null ? '?' : String(status.split('\n').filter(Boolean).length),
  });
}

function hrWriterLine(cwd, root, cand, home) {
  var sid = String(cand.sessionId || '');
  if (!/^[A-Za-z0-9._-]+$/.test(sid)) return '';
  if (!home) { ah.unable('handover-resume:no_home'); return ''; } // no usable home: no session transcript to compare with
  var repo = ah.path.join(root, '../..'), roots = [repo];
  if (cwd && roots.indexOf(cwd) === -1) roots.push(cwd);
  for (var i = 0; i < roots.length; i++) {
    var file = ah.path.join(ah.path.join(home, hrC('codex_handover.projects_dir')), String(roots[i]).replace(/[/\\:.]/g, '-')) + '/' + sid + '.jsonl';
    var m = ah.fs.mtimeMs(file);
    if (m === null) continue;
    var gap = m - cand.mtimeMs;
    if (!(gap > ah.cfgNum('codex_handover.writer_grace_ms'))) return '';
    return hrR('codex_handover.resume_writer', { sid: sid, min: Math.round(gap / 60000), iso: new Date(m).toISOString().replace(/\.\d{3}Z$/, 'Z') });
  }
  return '';
}

// The same session's fresh handover, inline: its Session rules then its Next action sections (codex_handover.inline_headings, in that order),
// each capped on its own by codex_handover.inline_max_lines and inline_max_chars, from at most codex_handover.inline_read_bytes of the file,
// so a long section never floods the start of the session and never cuts the rules for the next action.
function hrCap(text, maxLines, maxChars) {
  var lines = text.split('\n'), cut = lines.length > maxLines, out = lines.slice(0, maxLines).join('\n');
  if (out.length > maxChars) {
    // end at a whole line, else a whole sentence, never in the middle of one
    var head = out.slice(0, maxChars), end = head.lastIndexOf('\n');
    if (end <= 0) { var m = /^[\s\S]*[.!?](?=\s)/.exec(head); end = m ? m[0].length : head.lastIndexOf(' '); }
    out = end > 0 ? head.slice(0, end) : head;
    var last = out.charCodeAt(out.length - 1);
    if (last >= 0xD800 && last <= 0xDBFF) out = out.slice(0, -1); // never half of a surrogate pair
    cut = true;
  }
  return { text: out, cut: cut };
}

function hrInline(cand) {
  var content = ah.fs.readText(cand.filePath, ah.cfgNum('codex_handover.inline_read_bytes'));
  if (content === null) return '';
  var parts = [], anyCut = false, maxLines = ah.cfgNum('codex_handover.inline_max_lines'), maxChars = ah.cfgNum('codex_handover.inline_max_chars');
  hrC('codex_handover.inline_headings').forEach(function (h) {
    var body = cb.extractSection(content, h);
    if (!body) return;
    var c = hrCap(body, maxLines, maxChars);
    if (c.cut) anyCut = true;
    parts.push(hrR('codex_handover.inline_section', { heading: h, body: c.text }));
  });
  if (parts.length === 0) return '';
  var out = parts.join('\n');
  return anyCut ? out + '\n' + hrR('codex_handover.inline_more', { path: cand.filePath }) : out;
}

// The pointer for a handover this session did not write, or that work has overtaken: its path only, never a claim that it replaces the
// compaction summary.
// `want`: when this session's own resume state (written by an earlier resume) names this very file, unchanged since, say that instead of
// "other session".
function hrStale(cand, want) {
  var seen = want ? cb.readObj(hrC('codex_handover.state_dir') + '/' + hrC('codex_handover.resume_state_prefix') + want + '.json') : null;
  return hrR(seen && seen.handoverFile === cand.filePath && cand.mtimeMs <= seen.ts ? 'codex_handover.resume_started' : 'codex_handover.resume_stale', { path: cand.filePath, date: cand.date, sid: cand.sessionId });
}

function hrBuild(cand, outcome, prefix, freshness, writer, told) {
  var md = hrC('codex_handover.md_suffix'), seqLabel = cand.filePath.slice(cand.filePath.lastIndexOf('/') + 1); // a clear may resume from a PRECOMPACT snapshot
  var pred = cand.seq > 1 && ho.handoverRe.test(seqLabel) ? (cand.seq === 2 ? hrC('codex_handover.handover_plain') : hrC('codex_handover.handover_prefix') + '-' + (cand.seq - 1) + md) : null;
  var L = [hrR('codex_handover.resume_head', { prefix: prefix, path: cand.filePath, seq_label: seqLabel, pred: pred ? hrR('codex_handover.resume_pred', { pred: pred }) : '', date: cand.date, sid: cand.sessionId, outcome: outcome ? hrR('codex_handover.resume_outcome', { outcome: outcome }) : '' })];
  if (freshness) L.push(freshness);
  if (writer) L.push(writer);
  // `told`: the text goes on to order reading the whole file, so none of it is repeated here
  var inline = told ? '' : hrInline(cand);
  if (inline) L.push('', inline);
  return L.join('\n');
}

// Whether `found` is THIS session's own handover and no counted work followed it: a rotation marker names it (the rotation required a
// fresh handover), else the same session id with cb.isFresh true over the transcript tail, or null (a format the scan cannot read, e.g. Codex). A missing transcript is not fresh.
function hrOwnFresh(p, found, want, rot, cwd) {
  if (rot) return true;
  if (!want || found.sessionId !== want || typeof p.transcript_path !== 'string' || !p.transcript_path) return false;
  var tp = hookProc.open(p, p.transcript_path), lines = tp ? ah.fs.tailLines(tp, cb.n('ctxbudget.tail_bytes'), false) : null;
  if (lines === null) return false;
  var fresh = cb.isFresh(lines, found.mtimeMs, ah.fs.realpath(cwd) || cwd);
  // the scan reads Claude rows only: a null is fresh for a Codex payload (a format it cannot read says nothing against the own handover);
  // on Claude a null (unreadable row, bad timestamp, no message row in the tail) stays stale
  return fresh === true || (fresh === null && cb.codexPayload(p));
}

// auto-rotate (T-321): after a clear the native session or thread id changes, so "the same session's handover" names nothing. A rotation marker
// the auto_rotate job wrote before it sent the /clear (Orca chat id -> handover path) names THE handover instead. The chat id is the session's
// own (env, harness identity); the marker must be fresh, not failed and not used. Returns {rel, marker, cand} or null.
function hrRotation(p, root, source, now, cwd) {
  var from = hrC('auto_rotate.resume_sources');
  if ((source !== from.clear && source !== from.startup) || ah.harness.name() !== hrC('auto_rotate.harness')) return null;
  var id = ah.harness.envIdentity(hrC('auto_rotate.identity_field'));
  if (id === null || !ah.re.test(hrC('auto_rotate.id_re'), '', id)) return null;
  var rel = hrC('auto_rotate.dir') + '/' + hrC('auto_rotate.marker_prefix') + id + hrC('auto_rotate.file_ext'), m = null;
  try { m = JSON.parse(ah.state.readText(rel)); } catch (e) { m = null; }
  if (!m || typeof m !== 'object' || Array.isArray(m) || m.chatId !== id || m.status === hrC('auto_rotate.statuses').failed || m.consumedAt !== undefined || m.unverifiedAt !== undefined) return null;
  // Orca's own clear ends the process: the next message starts a fresh one (startup), and only a clear Orca completed counts there
  if ((m.codex || cb.codexPayload(p)) && (!m.codex || !cb.codexLead(p) || m.sessionId === p.session_id || typeof m.clearedAt !== 'number')) return null;
  if (source === from.startup && typeof m.clearedAt !== 'number') return null;
  var since = typeof m.clearedAt === 'number' ? m.clearedAt : m.writtenAt, age = ah.cfgNum('auto_rotate.marker_max_age_ms');
  if (typeof since !== 'number' || now - since > (since === m.clearedAt ? age : Math.min(age, ah.settings.num('auto_rotate.set_verify_timeout_ms'))) || typeof m.handoverPath !== 'string') return null;
  var cand = hrNamed(root, m.handoverPath, cwd, m.sessionId);
  return cand ? { rel: rel, marker: m, cand: cand, id: id } : null;
}

// The handover (or the snapshot that stood in for one) a marker names.
// The workspace's own folder is searched first. A handover the clear accepted in a submodule or nested repository lies outside it: the marker's own
// path then counts when it is a regular file that is the marking session's own handover in a handovers folder of this workspace (cb.ownedHandover).
function hrNamed(root, path, cwd, sid) {
  var found = ho.collect(root, ho.handoverRe, null).concat(ho.collect(root, ho.precompactRe, null)).filter(function (x) { return x.filePath === path; })[0];
  if (found || typeof path !== 'string' || typeof sid !== 'string' || sid === '' || typeof cwd !== 'string') return found;
  var st = ah.fs.lstat(path), real = st && st.kind === 'file' ? ah.fs.realpath(path) : null;
  if (real === null || cb.ownedHandover(sid, cwd, real) === null) return undefined;
  var parts = real.split('/'), m = ho.handoverRe.exec(parts[parts.length - 1]);
  return m ? { filePath: real, mtimeMs: ah.fs.mtimeMs(real), date: parts[parts.length - 3], sessionId: parts[parts.length - 2], seq: m[1] ? parseInt(m[1], 10) : 1 } : undefined;
}

// A /clear the owner typed at this directory (GH #1442): the file the Stop check wrote names the handover. Same shape as hrRotation, no chat id.
function hrOwnerClear(p, root, source, now) {
  var dir = cb.cwdOf(p), from = hrC('auto_rotate.resume_sources');
  if (dir === null || (source !== from.clear && !(source === from.startup && cb.orcaChat(p)))) return null;
  var rel = cb.ownerClearRel(dir, p), m = cb.readObj(rel);
  if (m && m.sessionId === String(p.session_id || '')) return null; // the same session started again: nothing was cleared
  if (!m || m.consumedAt !== undefined || typeof m.writtenAt !== 'number' || now - m.writtenAt > ah.cfgNum('auto_rotate.owner_max_age_ms')) return null;
  var cand = hrNamed(root, m.handoverPath, dir, m.sessionId);
  return cand ? { rel: rel, marker: m, cand: cand, id: null } : null;
}

// The marker is used once: it is rewritten with consumedAt (never deleted), one `verified` ledger line and the success counter record that
// the clear the job sent has arrived as a SessionStart(source clear).
function hrConsumeRotation(p, rot, now) {
  // the note for the owner's own clear names the same handover: used with it, so a later /clear does not resume from it again
  var dir = cb.cwdOf(p), rel = dir === null ? null : cb.ownerClearRel(dir, p), own = rel === null ? null : cb.readObj(rel);
  // `typed`: the note itself was used (no rotation marker), so a chat still needs the recap's trigger
  if (own && own.consumedAt === undefined) cb.atomic(rel, Object.assign({}, own, { consumedAt: now }, rot.id === null ? { typed: true } : {}));
  if (rot.id === null) return;
  try {
    ah.state.writeAtomic(rot.rel, JSON.stringify(Object.assign({}, rot.marker, { status: hrC('auto_rotate.statuses').consumed, consumedAt: now })));
    ah.state.appendFile(hrC('auto_rotate.dir') + '/' + hrC('auto_rotate.ledger_file'), JSON.stringify({ ts: now, outcome: hrC('auto_rotate.outcomes').verified, chatId: rot.id, requestedAt: rot.marker.writtenAt, detail: '' }) + '\n');
  } catch (e) { ah.unable('handover-resume:rotation_marker'); }
  ah.metric(hrC('auto_rotate.metric'), ['outcome', hrC('auto_rotate.outcomes').verified]);
}

// The last answers after a /clear typed in a terminal (clear_recap): this hook's systemMessage. An Orca chat drops that message, so the
// auto_rotate job triggers the recap there instead. The job wrote the text; nothing is selected or rendered here.
function hrRecap(p, rot) {
  if (rot.id !== null || cb.orcaChat(p) || !ah.settings.bool('clear_recap.set_enabled') || ah.settings.enum('clear_recap.set_terminal_channel') !== 'system_message') return null;
  var recap = cb.readObj(cb.rotFile('clear_recap.file_prefix', cb.ownerKey(cb.cwdOf(p), p)));
  if (!recap || recap.sessionId !== rot.marker.sessionId || typeof recap.text !== 'string' || !recap.text) return null;
  ah.metric(hrC('clear_recap.metric'), ['outcome', 'shown']);
  return recap.text;
}

function hrNegative(event) {
  return { advisory: text.advisoryJson(event, text.message('order', hrC('codex_handover.resume_guard'), { what: hrC('codex_handover.neg_what'), why: hrC('codex_handover.neg_why'), instead: hrC('codex_handover.neg_instead') })) };
}

function decide(p) {
  if (ah.env.get(hrC('codex_handover.judge_child_env')) === hrC('codex_handover.judge_child_on')) return 'allow';
  if (!ah.settings.bool('codex_handover.setting_resume') || !p || typeof p !== 'object' || Array.isArray(p)) return 'allow';
  var cwd = p.cwd;
  if (!cwd || typeof cwd !== 'string') return 'allow';
  if (!ah.path.isAbsolute(cwd)) { ah.unable('handover-resume:relative_cwd'); cwd = hookProc.cwd(p); } // resolved against the stand-in directory
  var source = typeof p.source === 'string' ? p.source : '', compactOrClear = hrC('codex_handover.resume_sources').indexOf(source) >= 0;
  var event = typeof p.hook_event_name === 'string' && p.hook_event_name ? p.hook_event_name : hrC('codex_handover.resume_event');
  var rr = ho.repoRoot(cwd);
  if (rr === null) { ah.unable('handover-resume:repo_unsure'); rr = cwd; } // a checkout the host cannot classify is read as the directory itself
  var root = ah.path.join(rr, hrC('codex_handover.handovers_dir'));
  var rawSid = p.session_id !== undefined && p.session_id !== null ? String(p.session_id) : '';
  var want = rawSid ? ho.sanitize(rawSid) : '';
  var now = ah.clock.now(), maxAge = ah.cfgNum('codex_handover.resume_max_age_ms');
  var snap = want ? (function () {
    var c = ho.collect(root, ho.precompactRe, want);
    if (c.length === 0) return null;
    c.sort(function (a, b) { return (b.mtimeMs - a.mtimeMs) || (b.seq - a.seq); });
    return c[0];
  })() : null;
  if (snap && (now - snap.mtimeMs) > maxAge) snap = null;
  var rot = hrRotation(p, root, source, now, cwd) || hrOwnerClear(p, root, source, now), found = rot ? rot.cand : ho.newestHandover(root, want);
  if (!found || (!rot && (now - found.mtimeMs) > maxAge)) {
    if (snap) {
      return { advisory: text.advisoryJson(event, text.message('order', hrC('codex_handover.resume_guard'), {
        what: hrR('codex_handover.snaponly_what', { written: new Date(snap.mtimeMs).toISOString() }), why: hrC('codex_handover.snaponly_why'), instead: hrR('codex_handover.snaponly_instead', { path: snap.filePath }), details: true, extra: [snap.filePath],
      })) };
    }
    return !found && compactOrClear ? hrNegative(event) : 'allow';
  }
  var prefix = compactOrClear ? hrC('codex_handover.prefix_continuation') : hrC('codex_handover.prefix_previous');
  var home = ah.home(), ownFresh = hrOwnFresh(p, found, want, rot, cwd);
  var ctx = ownFresh ? hrBuild(found, hrIndexOutcome(root, found.date, found.sessionId, found.seq), prefix, hrFreshness(cwd, found.mtimeMs), hrWriterLine(cwd, root, found, home), !!rot) : hrStale(found, want);
  // a fresh handover of this session makes the mechanical snapshot noise: it is still written, just not advertised
  // beside another session's handover (reference only) the snapshot, always this session's own, orders nothing; beside this session's own
  // overtaken handover a newer snapshot is ordered read
  if (snap && !ownFresh) ctx += '\n\n' + hrR(found.sessionId !== want ? 'codex_handover.snap_other' : snap.mtimeMs > found.mtimeMs ? 'codex_handover.snap_newer' : 'codex_handover.snap_older', { path: snap.filePath });
  // the verification rail (tasklist-guard) follows only a resume that injected the handover's own state; a reference-only line asks for nothing to verify
  if (rawSid && ownFresh) {
    try { ah.state.writeAtomic(hrC('codex_handover.state_dir') + '/' + hrC('codex_handover.resume_state_prefix') + ho.sanitize(rawSid) + '.json', JSON.stringify({ handoverFile: found.filePath, ts: now })); } catch (e) { /* the verification rail just stays inactive */ }
  }
  var recap = null;
  if (rot) {
    try { recap = hrRecap(p, rot); } catch (e) { ah.unable('handover-resume:recap'); } // the resume never waits on the recap
    hrConsumeRotation(p, rot, now);
    var live = Array.isArray(rot.marker.running) ? rot.marker.running.filter(function (x) { return typeof x === 'string' && x; }) : [];
    var orders = hrC('auto_rotate.resume_orders'), role = typeof rot.marker.role === 'string' ? rot.marker.role : '';
    ctx += '\n\n' + (typeof orders[role] === 'string' ? text.render(orders[role], { path: found.filePath }) : hrR('auto_rotate.resume_order', { path: found.filePath })) + (live.length ? ' ' + hrR('auto_rotate.resume_running', { agents: live.join('; ') }) : '');
  }
  if (recap === null) return { advisory: text.advisoryJson(event, ctx) };
  return { advisory: JSON.stringify({ systemMessage: recap, hookSpecificOutput: { hookEventName: event, additionalContext: ctx } }) };
}
