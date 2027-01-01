// check = "model-routing" (PreToolUse on Agent and Task; mirrors hooks/model-routing-guard.js). Nudges agent spawns toward the cheapest
// model that fits the task SHAPE: execution-shaped work belongs on haiku, planning-shaped work on opus or fable. An anti-waste net,
// not a security boundary: it classifies by keyword signals in the spawn's description and prompt. The block path fires only on the
// unambiguous misroute (mechanical-only work pinned to a flagship model on a generic agent, or an omitted model in strict mode), and a
// debate-role word, a research reading or a Jev relaxation downgrades it to an advisory. Every answer rides a Routed verdict: the
// verdict plus the route telemetry row the daemon records (what was asked for, what the table recommended, what the check did).
// Rows and exemptions keep the Node order. Keys, signal lists, patterns and texts: small_guards.toml (model_routing.*).
'use strict';

// The number of phrases of the list `key` that occur as consecutive tokens. `set` holds the distinct tokens, so a phrase whose first
// word is absent is dismissed at once and only the occurrences of a first word are walked (a brief is bounded but can be large).
// A case-insensitive test of the defaults pattern `key` (JavaScript syntax) by the engine's linear-time matcher: the briefs can be large.
function mrT(key, t) { return ah.re.test(ah.cfg(key), 'i', t); }

function mrSig(tokens, set, key) {
  var list = ah.cfg(key), n = 0;
  for (var i = 0; i < list.length; i++) if (mrHasPhrase(tokens, set, list[i])) n++;
  return n;
}

function mrHasPhrase(tokens, set, phrase) {
  var parts = phrase.split(/\s+/).filter(Boolean);
  if (parts.length === 0 || !set.has(parts[0])) return false;
  if (parts.length === 1) return true;
  for (var at = tokens.indexOf(parts[0]); at >= 0 && at + parts.length <= tokens.length; at = tokens.indexOf(parts[0], at + 1)) {
    var ok = true;
    for (var j = 1; j < parts.length; j++) if (tokens[at + j] !== parts[j]) { ok = false; break; }
    if (ok) return true;
  }
  return false;
}

// NFKC fold, lowercase, split on anything that is not a letter or digit (Unicode-aware), so a phrase matches on whole words.
function mrTokenize(s) {
  if (typeof s !== 'string' || s.length === 0) return [];
  // plain ASCII (the common brief) needs no folding and splits on a cheap class; the Unicode property class below is the slow path
  if (!/[^\x00-\x7f]/.test(s)) return s.toLowerCase().match(/[a-z0-9]+/g) || [];
  var t = s;
  try { t = t.normalize('NFKC'); } catch (e) { /* keep the raw text on bad input */ }
  return t.toLowerCase().match(/[\p{L}\p{N}]+/gu) || [];
}

function mrStrip(s) { return s.replace(jx.re('model_routing.code_fence_re'), ' ').replace(jx.re('model_routing.inline_code_re'), ' '); }

function mrReadOnlyMechanical(corpus) {
  return mrT('model_routing.readonly_re', corpus) && mrT('model_routing.mechanical_shape_re', corpus) &&
    !mrT('model_routing.review_design_verb_re', mrStrip(corpus));
}

function mrReasoning(corpus) { return mrT('model_routing.reasoning_re', mrStrip(corpus)); }

function mrRank(model) { var t = ah.cfg('model_routing.model_rank'); return Object.prototype.hasOwnProperty.call(t, model) ? t[model] : null; }

function mrDeployShaped(corpus) {
  if (mrT('model_routing.deploy_strong_re', corpus)) return true;
  var kinds = {}, count = 0, aliases = ah.cfg('model_routing.deploy_weak_aliases');
  var hits = ah.re.findAll(ah.cfg('model_routing.deploy_weak_re'), 'i', corpus);
  for (var i = 0; i < hits.length; i++) {
    var k = corpus.slice(hits[i][0], hits[i][1]).toLowerCase();
    if (Object.prototype.hasOwnProperty.call(aliases, k)) k = aliases[k];
    k = k.replace(/s$/, '');
    if (!kinds[k]) { kinds[k] = true; count++; }
  }
  return count >= ah.cfgNum('model_routing.deploy_weak_threshold');
}

// The tier an omitted model inherits: the payload's parent model, else the newest assistant entry of the transcript tail whose
// model names a known family (session_model_families, first match). null when unknown.
function mrFamily(id) {
  var m = String(id || '').toLowerCase(), fams = ah.cfg('model_routing.session_model_families');
  for (var i = 0; i < fams.length; i++) if (m.indexOf(fams[i]) >= 0) return fams[i];
  return null;
}

function mrInheritedTier(p) {
  var direct = mrFirstStr(p, ['parent_model', 'model']);
  if (direct !== null) return mrFamily(direct);
  return mrTranscriptFamily(p);
}

// The family of the newest assistant entry of the transcript tail (the session's own model), null when unknown or unreadable.
function mrTranscriptFamily(p) {
  var tp = typeof p.transcript_path === 'string' ? p.transcript_path : '';
  if (!tp || !ah.path.isAbsolute(tp)) return null;
  var r = ah.transcript.tailEntries(tp, ah.cfgNum('model_routing.session_model_window_bytes'), ah.cfgNum('model_routing.session_model_line_max_bytes'),
    [['type'], ['message', 'model']], ah.cfgNum('model_routing.session_model_max_lines'));
  if (r === null || !r.lines) return null;
  for (var i = r.lines.length - 1; i >= 0; i--) {
    var e = r.lines[i][1];
    if (typeof e === 'string') { try { e = JSON.parse(e); } catch (x) { continue; } }
    if (!jx.isObj(e) || e.type !== 'assistant' || !jx.isObj(e.message) || typeof e.message.model !== 'string') continue;
    var f = mrFamily(e.message.model);
    if (f !== null) return f;
  }
  return null;
}

// The role agent a brief belongs to (model_routing.steer_rows, first match wins), or null: only a generic or worker spawn is steered,
// never one that already names a role agent. The description plus a bounded prompt prefix is read; a veto word keeps the brief on the worker.
function mrSteer(description, prompt, subagentType) {
  var from = ah.cfg('model_routing.steer_from_types');
  if (from.indexOf(jx.asciiLower(subagentType)) < 0) return null;
  var rows = ah.cfg('model_routing.steer_rows');
  var brief = description + '\n' + jx.sliceUnits(prompt, ah.cfgNum('model_routing.steer_prompt_chars'));
  // a review seat is never steered (it is the reviewer's job, whatever work words the subject carries)
  if (ah.re.test(ah.cfg('model_routing.explore_hint_skip_re').reviewer, 'r', brief)) return null;
  var reviewTokens = mrTokenize(brief);
  if (mrSig(reviewTokens, new Set(reviewTokens), 'advisor.review_signals') > 0) return null;
  // a negated instruction ('do not deploy') names work the brief forbids: it must not steer to the role that does it
  var tokens = mrTokenize(brief.replace(jx.re('model_routing.steer_negated_re', 'gi'), ' '));
  var set = new Set(tokens);
  for (var i = 0; i < rows.length; i++) {
    var r = rows[i], hit = false, vetoed = false, j;
    for (j = 0; j < r.phrases.length && !hit; j++) hit = mrHasPhrase(tokens, set, r.phrases[j]);
    if (!hit) continue;
    for (j = 0; j < r.veto.length && !vetoed; j++) vetoed = mrHasPhrase(tokens, set, r.veto[j]);
    if (!vetoed) return r;
  }
  return null;
}

function mrBlock(t) { return { exact: { code: 2, out: text.blockJson(t), err: '' } }; }
function mrAdvise(t) { return { exact: { code: 0, out: text.advisoryJson('PreToolUse', t) + '\n', err: '' } }; }

function mrBlockMsg(what, why, instead, override) {
  return text.message('block', ah.cfg('model_routing.guard_name'), { what: what, why: why, instead: instead, override: override });
}

// tip(what, instead, why) -> the advisory verdict in the shared warn layout.
function mrTip(what, instead, why) {
  return mrAdvise(text.message('warn', ah.cfg('model_routing.message_guard'), { what: what, instead: instead, why: why }));
}

function mrPass(key, args) { return text.render(ah.cfg(key), args); }

function mrBounded(s) {
  var limit = ah.cfgNum('telemetry.token_max_len'), out = [], used = 0;
  var cps = Array.from(s);
  for (var i = 0; i < cps.length; i++) {
    var n = jx.utf8Len(cps[i]);
    if (used + n > limit) break;
    out.push(cps[i]);
    used += n;
  }
  return out.join('');
}

// The spawn identity a retry keeps: the session, the parent agent, the subagent type and a hash of a bounded prefix of the prompt
// (hashed, never stored).
function mrRouteKey(p, subagentType) {
  var inp = jx.field(p, 'tool_input');
  var prompt = typeof jx.field(inp, 'prompt') === 'string' ? inp.prompt : '';
  var keep = ah.cfgNum('model_routing.key_prefix_chars');
  var prefix = Array.from(prompt.slice(0, keep * 2)).slice(0, keep).join(''); // code points, without spreading a large brief
  var sid = typeof p.session_id === 'string' ? p.session_id : '', aid = typeof p.agent_id === 'string' ? p.agent_id : '';
  var identity = [mrBounded(sid), mrBounded(aid), mrBounded(subagentType), ah.fnv(prefix)].join('\u001f');
  return 'spawn-' + ah.fnv(identity);
}

function mrFirstStr(p, keys) {
  for (var i = 0; i < keys.length; i++) { var v = jx.field(p, keys[i]); if (typeof v === 'string' && v.trim()) return v; }
  return null;
}

function mrParentModel(p) {
  var m = mrFirstStr(p, ['parent_model', 'model']);
  if (m !== null) return jx.asciiLower(m.trim());
  // the payload names no model: the session model the transcript records (newest assistant entry), else unknown
  var fam = mrTranscriptFamily(p);
  return fam !== null ? fam : ah.cfg('telemetry.inherit_prefix') + 'unknown';
}

// A role steer is an advisory: the spawn runs on the model it asked for (an inherited one resolves to the parent's), the suggested
// agent's model alias rides recommended_tier.
function mrRequestedModel(requested, parent) { return requested.indexOf(ah.cfg('telemetry.inherit_prefix')) === 0 ? parent : requested; }

function mrSelected(requested, parent, recommended, outcome) {
  var prefix = ah.cfg('telemetry.inherit_prefix');
  if ((outcome === 'down' || outcome === 'up') && mrRank(recommended) !== null) return recommended;
  if (outcome === 'exempt' && mrRank(recommended) !== null && recommended !== requested) return recommended;
  if (requested.indexOf(prefix) === 0) return parent;
  return requested;
}

// The verdict `v` wrapped with its route row.
function mrRouted(v, p, input, cls, recommended, outcome) {
  var prefix = ah.cfg('telemetry.inherit_prefix');
  var parent = mrParentModel(p);
  var requested = input.omitted ? prefix + (parent.indexOf(prefix) === 0 ? parent.slice(prefix.length) : parent) : input.model;
  var blocked = !!(v && v.exact && v.exact.code === 2);
  return {
    routed: {
      verdict: v,
      meta: [{
        requested_model: requested, parent_model: parent, task_class: cls, recommended_tier: recommended,
        selected_model: cls === 'steer' ? mrRequestedModel(requested, parent) : mrSelected(requested, parent, recommended, outcome), outcome: outcome, spawn_key: mrRouteKey(p, input.subagentType),
        delegate: outcome === 'down' && blocked, blocked: blocked,
      }],
    },
  };
}

// The handover-delegation advisory: once per session, independent of the model table. A verdict, or null when it does not apply.
function mrHandover(p, corpus) {
  // JavaScript RegExp (jx.re), not mrT: the patterns need lookaheads
  if (!jx.re('model_routing.handover_object_re', 'i').test(corpus) && !jx.re('model_routing.handover_path_re', 'i').test(corpus)) return null;
  var home = ah.home();
  if (!home) return null;
  var sid = p.session_id !== undefined && p.session_id !== null ? String(p.session_id) : '';
  var safe = (sid || ah.cfg('model_routing.unknown_session')).replace(jx.re('model_routing.session_safe_re', 'g'), '_');
  var rel = ah.cfg('model_routing.state_dir') + '/' + ah.cfg('model_routing.handover_state_prefix') + safe + ah.cfg('model_routing.handover_state_suffix');
  if (ah.fs.kind(home + '/' + rel) !== null) return null; // already advised this session
  if (!ah.state.writeAtomic(rel, ah.cfg('model_routing.handover_state_json'))) return null; // cannot persist the cap: stay silent
  return mrAdvise(text.message('order', ah.cfg('model_routing.handover_guard'), {
    what: ah.cfg('model_routing.msg_handover_what'), why: ah.cfg('model_routing.msg_handover_why'), instead: ah.cfg('model_routing.msg_handover_instead'),
  }));
}

// True when Jev, asked in `on` mode within its budget, judged the spawn non-mechanical (so the block is relaxed to an advisory).
function mrJevRelaxes(corpus, p) {
  var id = ah.cfg('model_routing.jev_id');
  if (ah.jev.mode(id) === 'off') return false;
  var state = jx.sliceUnits(corpus, ah.cfgNum('model_routing.jev_state_limit'));
  var r = ah.jev.ask({
    id: id, sync: true, trust: 'relax_block', baseline: true, recordDisagreement: true, budgetMs: ah.cfgNum('model_routing.jev_budget_ms'),
    judgeLabel: ah.cfg('model_routing.jev_label_mechanical'), state: state,
    sessionId: typeof p.session_id === 'string' ? p.session_id : undefined,
    question: {
      type: 'choice', instructions: ah.cfg('model_routing.jev_question_instructions'),
      criteria: [
        [ah.cfg('model_routing.jev_label_mechanical'), ah.cfg('model_routing.jev_choice_mechanical')],
        [ah.cfg('model_routing.jev_label_authoring'), ah.cfg('model_routing.jev_choice_authoring')],
        [ah.cfg('model_routing.jev_label_research'), ah.cfg('model_routing.jev_choice_research')],
        [ah.cfg('model_routing.jev_label_plan_review'), ah.cfg('model_routing.jev_choice_plan_review')],
      ],
    },
  });
  return r === false;
}

// Each distinct review spawn (type, model, description, prompt) is blocked once and its identical retry passes. No session cap: with one,
// part of a batch of equal spawns was blocked and the rest passed. A state that cannot be saved lets the spawn pass, never a loop.
function mrReviewFirst(p, spawn) {
  return advisorKit.locked(p, function () {
    var st = advisorKit.load(p), seen = jx.isObj(st.reviewed) ? st.reviewed : {};
    var first = seen[spawn] === undefined;
    if (first) {
      seen[spawn] = ah.clock.now();
      advisorKit.trim(seen);
      st.reviewed = seen;
      first = advisorKit.save(p, st) !== false;
    }
    adv.metric(ah.cfg('advisor.kind_review'), 'flagged');
    adv.metric(ah.cfg('advisor.kind_review'), first ? 'injected' : 'suppressed');
    return first;
  }, false);
}

// A brief that clearly asks for changes (a leading write verb, a commit, or a strong write): "review" in its title then names a
// thing in the product, not the work. The loose write words (write_re, write_phrase_re) are left out: real reviews say them.
function mrRepairBrief(description, prompt, corpus) {
  // a title that names what is reviewed (a PR, a diff, commits, a branch) is a review, whatever its brief quotes
  if (mrT('model_routing.review_object_re', description)) return false;
  // the same named later in the title ("Final review of PR 12"): a review unless the title itself says to write
  if (mrT('model_routing.review_object_any_re', description) && !mrT('model_routing.title_write_re', description)) return false;
  if (mrT('model_routing.review_lead_re', description)) {
    var noWrite = jx.re('model_routing.review_no_write_re', 'gi'), plain = function (t) { return t.replace(noWrite, function (m, git) { return git ? m : ' '; }); };
    prompt = plain(prompt);
    corpus = plain(corpus);
  }
  var lead = jx.re('model_routing.write_lead_re', 'i');
  return lead.test(description) || lead.test(prompt) ||
    mrT('model_routing.commit_phrase_re', corpus.replace(jx.re('model_routing.negated_commit_re', 'gi'), ' ')) ||
    mrT('model_routing.strong_write_re', corpus.replace(jx.re('model_routing.negated_write_re', 'gi'), ' '));
}

// The reason that lets one start pass the seat rules: the line `lead-work: <reason>` at the top of its own prompt, logged like a lead's. Only
// such a line counts, never what a chat or a prompt says about models.
function mrReason(p, prompt, subagentType, model, kind) {
  var m = new RegExp(ah.cfg('lead_work.reason_re')).exec(prompt.trim().split('\n')[0].trim());
  if (m === null) return false;
  ah.state.appendFile(ah.cfg('script.write_root') + '/' + ah.cfg('coordinator_work.trips_file'), JSON.stringify({ ts: new Date(ah.clock.now()).toISOString(), event: ah.cfg('lead_work.trip_pass'),
    kind: kind, tool: p.tool_name, target: (subagentType + ' ' + model).trim(), reason: m[1].slice(0, ah.cfgNum('lead_work.reason_max')), session: p.session_id }) + '\n');
  return true;
}

// The model rules of a start (T-1256), with no advisor needed: the verdict that stops it, or null. The agent type alone decides; its title and its
// brief are never read, because a repair brief names the review it repairs.
function mrSeat(p, input, model, omitted, prompt) {
  var type = input.subagentType, key = jx.asciiLower(type), floors = ah.cfg('model_routing.seat_floors'), haiku = ah.cfg('model_routing.tier_haiku');
  var stop = function (what, why, instead, cls, tier, outcome) { return mrRouted(mrBlock(mrBlockMsg(what, ah.cfg(why), instead, '')), p, input, cls, tier, outcome); };
  if (ah.cfg('model_routing.cheap_seats').indexOf(key) >= 0) {
    if (!ah.settings.bool('model_routing.cheap_seats_setting') || model === haiku || (omitted && mrInheritedTier(p) === haiku) || mrReason(p, prompt, type, model, 'seat')) return null;
    var own = Object.prototype.hasOwnProperty.call(ah.cfg('model_routing.agent_models'), key);
    return stop(mrPass('model_routing.msg_seat_what', { agent: type, model: omitted ? ah.cfg('model_routing.msg_seat_inherited') : model }), 'model_routing.msg_seat_why',
      ah.cfg(own ? 'model_routing.msg_seat_instead_own' : 'model_routing.msg_seat_instead'), 'research', haiku, 'down');
  }
  if (!Object.prototype.hasOwnProperty.call(floors, key) || !ah.settings.bool('model_routing.seat_floor_setting')) return null;
  if (mrRank(model) === null || mrRank(model) >= mrRank(floors[key]) || mrReason(p, prompt, type, model, 'floor')) return null;
  return stop(mrPass('model_routing.msg_floor_what', { agent: type, model: model }), 'model_routing.msg_floor_why', mrPass('model_routing.msg_floor_instead', { floor: floors[key] }), 'planning', floors[key], 'up');
}

// The advisor-mode review rule: the block verdict, or null (rule off, no advisor tool, not review-shaped, flagship or unknown model,
// already blocked once for this spawn, a Stop continuation). Fails open.
function mrAdvisorReview(p, model, omitted, description, prompt, subagentType, flagship, corpus) {
  try {
    if (!ah.settings.bool('advisor.sw_review') || p.stop_hook_active === true) return null;
    // an implementation or mechanical agent (the shipped worker and mechanic) is review-shaped only when its description LEADS with a review word
    // ("Review PR 12"); a code-fix brief that merely mentions a review ("Fix the review findings") stays a worker spawn
    var implementer = ah.cfg('advisor.implementer_agent_types').indexOf(jx.asciiLower(subagentType)) >= 0;
    var dTokens = mrTokenize(description + ' ' + subagentType);
    if (implementer) {
      var lead = mrTokenize(description).slice(0, 1);
      if (!(mrSig(lead, new Set(lead), 'advisor.review_signals') > 0)) return null;
    } else if (!(mrSig(dTokens, new Set(dTokens), 'advisor.review_signals') > 0)) return null; // the description and agent type only: a brief that merely mentions a review is no review
    var typeTokens = mrTokenize(subagentType); // a reviewer agent type is a review whatever its brief asks for
    if (!(mrSig(typeTokens, new Set(typeTokens), 'advisor.review_signals') > 0) && mrRepairBrief(description, prompt, corpus)) return null;
    // A named agent without an explicit model runs on the model its own definition sets, not the session's: unknown, so allowed.
    if (omitted && ah.cfg('advisor.generic_agent_types').indexOf(jx.asciiLower(subagentType)) < 0) return null;
    var tier = omitted ? mrInheritedTier(p) : model;
    if (omitted) { if (tier === null || ah.cfg('model_routing.flagship_models').indexOf(tier) >= 0) return null; }
    else if (flagship) return null;
    var ok = advisorKit.locked(p, function () { // the per-agent fold the advisor-guard rules use, under the same state lock
      var st = advisorKit.load(p), view = advisorKit.fold(p, st);
      var has = advisorKit.present(p, view === null ? null : view.scan, view);
      advisorKit.save(p, st);
      return has;
    }, false);
    if (!ok) return null;
    if (!mrReviewFirst(p, ah.sha1(JSON.stringify([subagentType, model, description, prompt])))) return null;
    var shown = omitted ? text.render(ah.cfg('advisor.unknown_model_label'), { model: tier }) : model;
    return mrBlock(text.message('block', ah.cfg('advisor.guard_name'), {
      what: text.render(ah.cfg('advisor.msg_review_what'), { model: shown }), why: ah.cfg('advisor.msg_why'),
      instead: ah.cfg(implementer ? 'advisor.msg_review_instead_implementer' : 'advisor.msg_review_instead'), override: '',
    }));
  } catch (e) { return null; }
}

// Keep only a hash of the refused command. A matching retry consumes the allowance under the state lock.
function mrWorkerRetry(p, cmd, start, policy) {
  if (!p.session_id || !ah.home()) return true;
  var key = ah.sha1(JSON.stringify([p.session_id, p.cwd, cmd]));
  var name = policy.retry_prefix + '-' + key + ah.cfg('model_routing.handover_state_suffix');
  var rel = ah.cfg('model_routing.state_dir') + '/' + name;
  var lock = ah.state.lock(rel + ah.cfg('advisor.lock_suffix'), policy.retry_lock_group);
  if (lock === null) return true;
  try {
    var now = ah.clock.now(), previous = Number(ah.state.readText(rel));
    if (previous > 0 && previous <= now && now - previous <= policy.retry_ms) {
      if (!ah.state.writeAtomic(rel, '0')) return true;
      ah.state.appendFile(ah.cfg('script.write_root') + '/' + ah.cfg('coordinator_work.trips_file'),
        JSON.stringify({ ts: new Date(now).toISOString(), event: ah.cfg('lead_work.trip_pass'), kind: policy.kind,
          tool: p.tool_name, target: start.provider, reason: policy.retry_reason, session: p.session_id }) + '\n');
      return true;
    }
    if (!ah.state.writeAtomic(rel, String(now))) return true;
    ah.state.prune(policy.retry_prefix, name);
    return false;
  } finally { ah.state.unlock(lock); }
}

function mrWorkerStart(p) {
  if (ah.settings.enum('model_routing.mode_setting') === ah.cfg('model_routing.off_mode')) return 'allow';
  var cmd = p.tool_input && p.tool_input.command;
  if (typeof cmd !== 'string') return 'allow';
  var policy = ah.cfg('model_routing.worker_policy'), kinds = ah.cfg('model_routing.worker_kinds'), sizes = ah.cfg('model_routing.worker_sizes');
  var flagProviders = ah.cfg('model_routing.worker_flag_providers'), starts = workerStarts(cmd);
  for (var i = 0; i < starts.length; i++) {
    var start = starts[i], provider = Object.prototype.hasOwnProperty.call(sizes, start.provider) ? sizes[start.provider] : null;
    if (start.followUp || flagProviders.indexOf(start.provider) < 0) continue;
    var kindOf = function (brief) { return kinds.find(function (row) { return new RegExp(row.pattern, 'i').test(brief.trim()); }); };
    var spec = start.brief;
    if (!spec && start.file && start.file !== '-' && typeof p.cwd === 'string') {
      var path = ah.path.isAbsolute(start.file) ? start.file : ah.path.join(p.cwd, start.file);
      spec = ah.fs.readText(path, ah.cfgNum('model_routing.scan_limit')) || '';
    }
    var paragraph = spec.trim().split(/\r?\n[ \t]*\r?\n/, 1)[0], first = paragraph.split(/\r?\n/, 1)[0];
    if (mrT('model_routing.worker_lead_title_re', [start.name, start.title, first].join('\n'))) continue;
    var cue = (start.title || first).trim(), kind = kindOf(cue) || kindOf(first);
    var size = kind ? kind.size : policy.default_size;
    var missing = !start.model.trim() || !start.effort.trim();
    var tooLarge = provider && mrT('model_routing.worker_small_re', cue) &&
      !mrT('model_routing.worker_mixed_re', start.title + '\n' + paragraph) && new RegExp(provider.largest_re, 'i').test(start.model);
    if (!missing && !tooLarge) continue;
    if (mrReason(p, start.reason, start.provider, start.model, policy.kind)) continue;
    if (mrWorkerRetry(p, cmd, start, policy)) return 'allow';
    var pair = provider && provider[size];
    var what = tooLarge ? text.render(policy.too_large, { model: start.model }) : policy.what;
    var instead = pair ? text.render(policy.instead, { model: pair[0], effort: pair[1] }) : text.render(policy.generic_instead, { size: size });
    var reason = mrBlockMsg(what, policy.why, instead, policy.override);
    return coordinator.isCodexPayload(p) || cb.codexPayload(p) ? { exact: { code: 2, out: text.blockJson(reason), err: reason + '\n' } } : mrBlock(reason);
  }
  return 'allow';
}

function decide(p) {
  if (ah.settings.skipped(ah.cfg('model_routing.guard_name'))) return 'allow';
  if (p === null || typeof p !== 'object') p = {};
  if (p.tool_name === ah.cfg('spawn_usage.weekly_stop_bash_tool')) return mrWorkerStart(p);
  var inp = jx.isObj(p.tool_input) ? p.tool_input : null;
  var rawModel = inp !== null && typeof inp.model === 'string' ? inp.model : '';
  var model = jx.asciiLower(rawModel.trim());
  var omitted = !(inp !== null && typeof inp.model === 'string' && inp.model.trim().length > 0);
  var subagentType = inp !== null && typeof inp.subagent_type === 'string' ? inp.subagent_type.trim() : '';
  var input = { model: model, omitted: omitted, subagentType: subagentType };
  // a named agent whose definition sets the model (agent_models): an omitted model argument means that model, not the inherited tier
  // ownModel: the spawn runs on the model its agent definition declares (omitted, or the same one named): the row-1..3 mechanical and
  // deploy-floor rules judge a model somebody chose for a generic agent, not a role agent's own, so they skip it
  var agentModels = ah.cfg('model_routing.agent_models'), typeKey = jx.asciiLower(subagentType), ownModel = false;
  if (Object.prototype.hasOwnProperty.call(agentModels, typeKey)) {
    if (omitted) { model = agentModels[typeKey]; omitted = false; ownModel = true; } else ownModel = model === agentModels[typeKey];
  }
  var tierMain = ah.cfg('model_routing.tier_main'), tierHaiku = ah.cfg('model_routing.tier_haiku'), tierOpus = ah.cfg('model_routing.tier_opus');
  var routingMode = ah.settings.enum('model_routing.mode_setting');
  if (routingMode === ah.cfg('model_routing.off_mode')) {
    return mrRouted('allow', p, input, 'unknown', omitted ? ah.cfg('model_routing.tier_inherit') : model, 'allow');
  }
  var description = inp !== null && typeof inp.description === 'string' ? inp.description : '';
  var prompt = inp !== null && typeof inp.prompt === 'string' ? inp.prompt : '';
  var corpus = jx.sliceUnits(description + '\n' + prompt, ah.cfgNum('model_routing.scan_limit'));
  var workerPolicy = ah.cfg('model_routing.worker_policy');
  var workerSizes = ah.cfg('model_routing.worker_sizes');
  if (workerPolicy.protected_agents.indexOf(typeKey) >= 0 && new RegExp(workerSizes.claude.largest_re, 'i').test(model)) {
    if (mrReason(p, prompt, subagentType, model, workerPolicy.kind)) return 'allow';
    return mrRouted(mrBlock(mrBlockMsg(text.render(workerPolicy.native_large, { agent: subagentType, model: model }), workerPolicy.why,
      workerPolicy.native_instead, '')), p, input, 'mechanical', agentModels[typeKey] || tierMain, 'down');
  }

  if (mrSpawnBan(p)) {
    return mrRouted(mrBlock(mrBlockMsg(ah.cfg('model_routing.msg_update_what'), ah.cfg('model_routing.msg_update_why'), ah.cfg('model_routing.msg_update_instead'), '')),
      p, input, 'update', tierMain, 'exempt');
  }
  var seat = mrSeat(p, input, model, omitted, prompt);
  if (seat !== null) return seat;
  var handover = mrHandover(p, corpus);
  if (handover !== null) return mrRouted(handover, p, input, 'handover', tierMain, 'exempt');

  var tokens = mrTokenize(corpus);
  var tokenSet = new Set(tokens);
  var mechanical = mrSig(tokens, tokenSet, 'model_routing.mechanical'), complex = mrSig(tokens, tokenSet, 'model_routing.complex');
  // any planning signal (or heavy reading) vetoes the rows that steer to haiku
  var neverRoutine = mrSig(tokens, tokenSet, 'model_routing.never_routine');
  var mechanicalOnly = mechanical > 0 && complex === 0 && neverRoutine === 0 && !mrReasoning(corpus);
  if (mechanical > 0 && complex === 0 && neverRoutine > 0 && !mrReasoning(corpus)) {
    try { ah.metric('model_routing_never_routine', []); } catch (e) { /* counting never fails a hook */ }
  }
  var strict = routingMode !== ah.cfg('model_routing.advisory_mode');
  var exempt = mrT('model_routing.role_word_re', description);
  var researchExempt = !(mrSig(tokens, tokenSet, 'model_routing.hard_execution') > 0) && mrT('model_routing.research_re', corpus);
  var generic = subagentType === '' || subagentType === ah.cfg('model_routing.generic_type');
  var custom = subagentType !== '' && subagentType !== ah.cfg('model_routing.generic_type');
  var flagship = ah.cfg('model_routing.flagship_models').indexOf(model) >= 0;

  // Advisor mode (GH #404): a review-shaped spawn on a non-flagship model is blocked once when the session has an advisor tool.
  var advisorReview = mrAdvisorReview(p, model, omitted, description, prompt, subagentType, flagship, corpus);
  if (advisorReview !== null) return mrRouted(advisorReview, p, input, 'planning', tierOpus, 'up');

  // write/exec shape is judged first: a read-only research brief (a GET or a list) is no deploy work, whatever deploy words it carries
  var writeShaped = jx.re('model_routing.write_lead_re', 'i').test(description) || mrT('model_routing.write_phrase_re', corpus) || mrT('model_routing.commit_phrase_re', corpus.replace(jx.re('model_routing.negated_commit_re', 'gi'), ' ')) ||
    mrT('model_routing.strong_write_re', corpus.replace(jx.re('model_routing.negated_write_re', 'gi'), ' ')) ||
    mrT('model_routing.delete_re', corpus.replace(jx.re('model_routing.negated_delete_re', 'gi'), ' ')) || // #965: deleting or cleaning up is write work
    (!mrT('model_routing.readonly_override_re', corpus) && (mrT('model_routing.write_re', corpus) || mrT('model_routing.write_imperative_re', corpus)));
  // a brief that writes a file or report or runs a script or shell commands needs a type that can: no Explore hint (it has no Write/Edit)
  var execShaped = ah.settings.bool('model_routing.explore_exec_setting') && (mrT('model_routing.exec_report_re', corpus.replace(jx.re('model_routing.negated_write_re', 'gi'), ' ')) || mrT('model_routing.build_exec_re', corpus.replace(jx.re('model_routing.negated_write_re', 'gi'), ' ')) || mrT('model_routing.design_ask_re', corpus));
  // a brief told to write or save to a path needs a writing type too; only the Explore hint reads this, so a review that saves findings stays a review
  var pathWrite = ah.settings.bool('model_routing.explore_exec_setting') && mrT('model_routing.path_write_re', corpus);
  var suppressHaiku = ownModel;
  var floorName = ah.settings.enum('model_routing.deploy_floor_setting');
  // a role agent on its own model skips the floor only when that model ranks at or above it, or its type is listed as exempt (a read-only post-deploy checker)
  var floorForOwn = mrRank(floorName) !== null ? floorName : ah.cfg('model_routing.deploy_floor_default');
  var ownFloorExempt = ownModel && (ah.cfg('model_routing.deploy_floor_exempt_types').map(jx.asciiLower).indexOf(typeKey) !== -1 ||
    (mrRank(model) !== null && mrRank(floorForOwn) !== null && mrRank(model) >= mrRank(floorForOwn)));
  // the research exemption covers only the weak 'prod' words: a strong deploy signal or a secret, credential, rotate or roll-back word keeps the floor
  var readOnlyResearch = mrT('model_routing.research_re', corpus) && !writeShaped && !execShaped &&
    !mrT('model_routing.deploy_strong_re', corpus) && !mrT('model_routing.deploy_never_exempt_re', corpus);
  if (floorName !== ah.cfg('model_routing.deploy_floor_off') && !ownFloorExempt && !readOnlyResearch && mrDeployShaped(corpus.replace(jx.re('model_routing.quoted_text_re', 'g'), '$1 '))) {
    var floor = mrRank(floorName) !== null ? floorName : ah.cfg('model_routing.deploy_floor_default');
    // an omitted model inherits the session's: at or above the floor it is no cheap model (only an unknown or lower tier is advised)
    var inherited = omitted ? mrInheritedTier(p) : null;
    var inheritOk = inherited !== null && mrRank(inherited) !== null && mrRank(floor) !== null && mrRank(inherited) >= mrRank(floor);
    if (omitted && !inheritOk) {
      return mrRouted(mrTip(ah.cfg('model_routing.msg_deploy_omitted_what'), mrPass('model_routing.msg_deploy_omitted_instead', { floor: floor }), ah.cfg('model_routing.msg_deploy_why')),
        p, input, 'deploy', floor, 'up');
    }
    var mr = mrRank(model), fr = mrRank(floor);
    if (mr !== null && fr !== null && mr < fr) {
      var extra = model === tierHaiku && !mrReadOnlyMechanical(corpus) && mrT('model_routing.planning_intent_re', mrStrip(corpus))
        ? ah.cfg('model_routing.msg_deploy_low_extra') : '';
      return mrRouted(mrTip(mrPass('model_routing.msg_deploy_low_what', { model: model }), mrPass('model_routing.msg_deploy_low_instead', { floor: floor, extra: extra }),
        ah.cfg('model_routing.msg_deploy_why')), p, input, 'deploy', floor, 'up');
    }
    suppressHaiku = true;
  }

  // Row 1: mechanical-only on an explicit flagship model of a generic agent.
  if (!suppressHaiku && mechanicalOnly && !omitted && flagship && generic) {
    var reason = mrBlockMsg(mrPass('model_routing.msg_row1_what', { model: model }), ah.cfg('model_routing.msg_row1_why'), ah.cfg('model_routing.msg_row1_instead'), '');
    if (exempt) {
      return mrRouted(mrTip(mrPass('model_routing.msg_row1_role_what', { model: model }), ah.cfg('model_routing.msg_row1_role_instead'), ''), p, input, 'mechanical', tierHaiku, 'down');
    }
    if (researchExempt) {
      return mrRouted(mrTip(mrPass('model_routing.msg_row1_research_what', { model: model }), '', ''), p, input, 'research', model, 'exempt');
    }
    if (mrJevRelaxes(corpus, p)) {
      return mrRouted(mrTip(mrPass('model_routing.msg_row1_jev_what', { model: model }), ah.cfg('model_routing.msg_row1_jev_instead'), ''), p, input, 'mechanical', tierHaiku, 'exempt');
    }
    return mrRouted(mrBlock(reason), p, input, 'mechanical', tierHaiku, 'down');
  }

  // Row 2: mechanical-only, model omitted, generic agent.
  if (!suppressHaiku && mechanicalOnly && omitted && generic) { // a deploy-shaped spawn inheriting a model at or above the floor is never pushed to haiku
    if (strict) {
      if (mrJevRelaxes(corpus, p)) {
        return mrRouted(mrTip(ah.cfg('model_routing.msg_row2_jev_what'), ah.cfg('model_routing.msg_row2_jev_instead'), ''), p, input, 'mechanical', tierHaiku, 'exempt');
      }
      return mrRouted(mrBlock(mrBlockMsg(ah.cfg('model_routing.msg_row2_block_what'), ah.cfg('model_routing.msg_row2_block_why'), ah.cfg('model_routing.msg_row2_block_instead'),
        ah.cfg('model_routing.msg_row2_block_override'))), p, input, 'mechanical', tierHaiku, 'down');
    }
    return mrRouted(mrTip(ah.cfg('model_routing.msg_row2_adv_what'), ah.cfg('model_routing.msg_row2_adv_instead'), ah.cfg('model_routing.msg_row2_adv_why')), p, input, 'mechanical', tierHaiku, 'down');
  }

  // Row 3: mechanical-only on an explicit flagship model of a named custom agent.
  if (!suppressHaiku && mechanicalOnly && !omitted && flagship && custom) {
    if (!modelRouteFirstNotice(p, subagentType, model)) return mrRouted('allow', p, input, 'mechanical', tierHaiku, 'down');
    return mrRouted(mrTip(mrPass('model_routing.msg_row3_what', { model: model, subagent_type: subagentType }), ah.cfg('model_routing.msg_row3_instead'), ''), p, input, 'mechanical', tierHaiku, 'down');
  }

  // Row 4: a genuine planning-intent phrase on an explicit haiku.
  if (model === tierHaiku && !mrReadOnlyMechanical(corpus) && mrT('model_routing.planning_intent_re', mrStrip(corpus))) {
    return mrRouted(mrTip(ah.cfg('model_routing.msg_row4_what'), ah.cfg('model_routing.msg_row4_instead'), ''), p, input, 'planning', tierOpus, 'up');
  }

  // Role steering: a brief that names one role agent's job, sent to a generic agent or the worker, is advised toward that agent.
  var steered = mrSteer(description, prompt, subagentType);
  if (steered !== null) {
    return mrRouted(mrTip(mrPass('model_routing.msg_steer_what', { agent: steered.agent, from: subagentType === '' ? ah.cfg('model_routing.steer_generic_label') : subagentType }),
      mrPass('model_routing.msg_steer_instead', { agent: steered.agent }), ah.cfg('model_routing.msg_steer_why')), p, input, 'steer', steered.model, 'exempt');
  }

  // Row 6: a research-shaped generic spawn that writes nothing is nudged toward Explore, which cannot recurse.
  // #336: a review seat or a brief that runs tests is no read-only research, whatever else it says: no Explore hint
  var skipReason = null;
  if (generic && ah.settings.bool('model_routing.explore_hint_skip_setting')) {
    var skipRe = ah.cfg('model_routing.explore_hint_skip_re');
    if (ah.re.test(skipRe.reviewer, 'r', corpus)) skipReason = 'reviewer';
    else if (ah.re.test(skipRe.tests, 'r', corpus)) skipReason = 'tests';
  }
  if (skipReason !== null && mrT('model_routing.research_re', corpus) && !writeShaped && !execShaped && !pathWrite) {
    try { ah.metric('model_routing_explore_hint_skipped', ['reason', skipReason]); } catch (e) { /* counting never fails a hook */ }
    return mrRouted('allow', p, input, 'unknown', omitted ? ah.cfg('model_routing.tier_inherit') : model, 'allow');
  }
  if (generic && mrT('model_routing.research_re', corpus) && !writeShaped && !execShaped && !pathWrite) {
    return mrRouted(mrTip(ah.cfg('model_routing.msg_row6_what'), ah.cfg('model_routing.msg_row6_instead'), ah.cfg('model_routing.msg_row6_why')), p, input, 'research', ah.cfg('model_routing.explore_type'), 'exempt');
  }
  return mrRouted('allow', p, input, 'unknown', omitted ? ah.cfg('model_routing.tier_inherit') : model, 'allow');
}
