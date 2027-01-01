// check = "speculation-guard" (Stop; mirrors hooks/speculation-guard.js). Takes the reply being stopped (the payload's
// last_assistant_message, else the transcript's last assistant text), looks for hedge words that assert without evidence ("probably",
// "should be", "I suspect"), and logs by default when it finds one and the reply holds no acknowledgment that would make the hedge
// honest. A reply is blocked once per distinct text and at most a few times per configured window, so retries cannot wedge a turn.
// While the Jev master switch is on the reply is also asked about on the Jev lane (add-block trust: a confident "speculative" is logged or
// held independently of the word check; a hedge under a plan or expectation heading is asked once more with relax-block trust), every decision is written to the
// guard's own jev-judge.ndjson, and the Stop after a block reports that block's outcome to the Jev decision log. Anything this
// script cannot model exactly is counted (native_unable at `speculation-guard.*`) and decided natively before any side effect: a state
// file or transcript line only V8 reads is read as absent, a lone surrogate becomes U+FFFD, a relative transcript path reads nothing.
// The causal-claim scan (guards.inferenceCheck, default off) is lib/73-state.js (80-inference). Blocks are never gated by Jev or the advisory
// layer. Keys and texts: response_guards.toml (speculation_guard.*), inference.toml.
'use strict';

function sgT(key, flags, t) { return ah.re.test(ah.cfg(key), flags, t); }

function sgHasAck(t) {
  var ci = ah.cfg('speculation_guard.ack_ci'), cs = ah.cfg('speculation_guard.ack_cs'), i;
  for (i = 0; i < ci.length; i++) if (ah.re.test(ci[i], 'i', t)) return true;
  for (i = 0; i < cs.length; i++) if (ah.re.test(cs[i], '', t)) return true;
  return false;
}

// A label that follows the hedge in its own sentence and is written as a label (speculation_guard.ack_local_ci): '(not yet proven)',
// '\u2014 unconfirmed', ', my inference,', 'unconfirmed:' attached to the hedge by punctuation. A label before the hedge, in another
// sentence, or inside a description of another subject ('The ticket is unconfirmed; ... probably DNS') covers nothing. The sentence cut is
// speculation_guard.ack_scope_re: the text after the hedge is cut at its first match before the label is looked for.
function sgLocalAck(text, end) {
  var rest = sgSentenceRest(text, end), list = ah.cfg('speculation_guard.ack_local_ci');
  for (var i = 0; i < list.length; i++) if (ah.re.find(list[i], 'i', rest)) return true;
  return false;
}

// Same-turn tool evidence as citation (dogfood 2026-10-09): a reply that names specifics (paths, versions, numbers, identifiers) found in
// the output of tool calls made since the last human prompt cites that output, so its hedge is not an unevidenced guess.
function sgTurnOutputs(lines) {
  var human = false, outs = [], total = 0, cap = ah.cfgNum('speculation_guard.cite_output_max_chars');
  for (var i = lines.length - 1; i >= 0 && total < cap; i--) {
    var raw = lines[i];
    if (raw.indexOf('"user"') < 0) continue;
    var r = jx.parse(raw.trim());
    if (r.unsure) { ah.unable('speculation-guard:turn_line_unsure'); continue; }
    if (r.invalid || !jx.isObj(r.v) || r.v.type !== 'user') continue;
    var c = jx.isObj(r.v.message) ? r.v.message.content : undefined;
    if (typeof c === 'string') { if (r.v.isMeta !== true && c.trim() !== '' && c.indexOf('<') !== 0) break; continue; }
    if (!Array.isArray(c)) continue;
    var sawResult = false;
    for (var j = 0; j < c.length; j++) {
      var b = c[j];
      if (!jx.isObj(b)) continue;
      if (b.type === 'tool_result') {
        sawResult = true;
        var t = typeof b.content === 'string' ? b.content : (Array.isArray(b.content) ? b.content.map(function (x) { return jx.isObj(x) && typeof x.text === 'string' ? x.text : ''; }).join(' ') : '');
        total += t.length;
        outs.push(t);
      }
    }
    if (!sawResult && r.v.isMeta !== true && c.some(function (b) { return jx.isObj(b) && b.type === 'text' && typeof b.text === 'string' && b.text.trim() !== '' && b.text.indexOf('<') !== 0; })) break;
  }
  return outs.join('\n');
}

function sgCites(reply, lines) {
  if (lines === null) return false;
  var outs = sgTurnOutputs(lines);
  if (outs === '') return false;
  var toks = ah.re.findAll(ah.cfg('speculation_guard.cite_token_re'), '', reply), seen = {}, hits = 0, min = ah.cfgNum('speculation_guard.cite_min_len');
  for (var i = 0; i < toks.length && hits < ah.cfgNum('speculation_guard.cite_min_hits'); i++) {
    var tk = reply.slice(toks[i][0], toks[i][1]);
    if (tk.length < min || seen[tk] || !ah.re.test(ah.cfg('speculation_guard.cite_specific_re'), '', tk)) continue;
    seen[tk] = true;
    if (outs.indexOf(tk) >= 0) hits++;
  }
  return hits >= ah.cfgNum('speculation_guard.cite_min_hits');
}

// The text from `end` to the end of its sentence (speculation_guard.ack_scope_re).
function sgSentenceRest(text, end) {
  var rest = text.slice(end), cut = ah.re.find(ah.cfg('speculation_guard.ack_scope_re'), '', rest);
  return cut ? rest.slice(0, cut[0]) : rest;
}

// A "must be" / "should be" that states a duty, not a claim: the 40 units after it read as an obligation, its line is a requirement, or a
// "must be" names a deadline or a needed ability (must_duty_re). A "should be fixed now" (should_result_re) is an unchecked result.
function sgObligation(text, start, end) {
  if (text.slice(start, end).toLowerCase() === ah.cfg('speculation_guard.modal_must')) {
    if (jx.re('speculation_guard.must_duty_re', 'i').test(sgSentenceRest(text, end))) return true;
  } else if (sgT('speculation_guard.should_result_re', 'i', text.slice(end))) return false;
  // obligation_re has a lookahead, which ah.re (the engine's linear regex) cannot compile: it runs as a JavaScript RegExp
  if (jx.re('speculation_guard.obligation_re', 'i').test(jx.sliceUnits(text.slice(end), ah.cfgNum('speculation_guard.obligation_window')))) return true;
  var ls = start === 0 ? 0 : text.lastIndexOf('\n', start - 1) + 1, le = text.indexOf('\n', start);
  return sgT('speculation_guard.requirement_line_re', 'i', text.slice(ls, le < 0 ? text.length : le));
}

// A time estimate (speculation_guard.sw_forecast): the hedge at [start, end] speaks of when something is expected, by a row of
// speculation_guard.forecast_rows on the clause before it and the rest of its sentence.
function sgForecast(text, start, end) {
  if (!ah.settings.bool('speculation_guard.sw_forecast')) return false;
  var hedge = text.slice(start, end), rest = sgSentenceRest(text, end), before = text.slice(0, start);
  var cuts = ah.re.findAll(ah.cfg('speculation_guard.forecast_cut_re'), 'i', before);
  if (cuts.length) before = before.slice(cuts[cuts.length - 1][1]);
  return ah.cfg('speculation_guard.forecast_rows').some(function (r) {
    return ah.re.test(r.hedge, 'i', hedge) && ah.re.test(r.after, 'i', rest) && (r.before === '' || ah.re.test(r.before, 'i', before));
  });
}

// Hedge words that state no guess, by a row of speculation_guard.no_guess_rows on the text before them and the rest of their sentence: an
// earlier guess taken back ('that was my guess'), a design property of a part ('it must be a normal processor pin, so the code can read it').
function sgNoGuess(text, start, end) {
  var hedge = text.slice(start, end), before = text.slice(0, start), rest = sgSentenceRest(text, end);
  return ah.cfg('speculation_guard.no_guess_rows').some(function (r) {
    return ah.re.test(r.hedge, 'i', hedge) && ah.re.test(r.after, 'i', rest) && (r.before === '' || ah.re.test(r.before, 'i', before));
  });
}

// An unhedged completion claim (speculation_guard.claim_markers): true when any pattern matches.
function sgClaim(text) {
  var cl = ah.cfg('speculation_guard.claim_markers');
  for (var i = 0; i < cl.length; i++) if (ah.re.test(cl[i], 'i', text)) return true;
  return false;
}

// A direct question needs both interrogative form and a question mark in
// the same clause. An embedded question can end in a full stop.
function sgQuestion(text, start, end) {
  var boundary = ah.cfg('speculation_guard.question_boundary_re');
  var cuts = ah.re.findAll(boundary, 'i', text.slice(0, start));
  var clause = cuts.length ? cuts[cuts.length - 1][1] : 0, before = text.slice(clause, start);
  if (sgT('speculation_guard.question_indirect_re', 'i', before)) return true;
  var auxiliary = sgT('speculation_guard.question_auxiliary_re', 'i', before) &&
    (!sgT('speculation_guard.question_adverb_re', 'i', before) ||
     sgT('speculation_guard.question_time_subject_re', 'i', before + text.slice(end)));
  if (!auxiliary && !sgT('speculation_guard.question_start_re', 'i', before)) return false;
  // A single question may coordinate two actions ("fixed and released").
  // Keep the exception anchored to this hedge so it cannot cover a later claim.
  if (sgT('speculation_guard.question_coordinated_re', 'i', text.slice(clause))) return true;
  var stop = ah.re.find(auxiliary ? ah.cfg('speculation_guard.question_forward_re') : boundary, 'i', text.slice(end));
  return stop !== null && text.charAt(end + stop[0]) === '?';
}

// Prefer the first unqualified hedge in pattern order. A later promise covers
// only preceding hits. Retain one covered hit for Jev when all are covered.
function sgHit(text) {
  var promises = ah.re.findAll(ah.cfg('speculation_guard.check_promise_re'), 'i', text);
  var lastPromise = promises.length ? promises[promises.length - 1][0] : -1, covered = null;
  var markers = ah.cfg('speculation_guard.markers'), modal = ah.cfg('speculation_guard.modal_markers');
  for (var i = 0; i < markers.length; i++) {
    var all = rp.wordHits(markers[i], 'i', text);
    if (all.length === 0) continue;
    var first = text.slice(all[0][0], all[0][1]), isModal = modal.indexOf(first.toLowerCase()) >= 0;
    for (var j = 0; j < all.length; j++) {
      // A question exempts only this occurrence. A later assertion can use the same words.
      if (sgQuestion(text, all[j][0], all[j][1])) continue;
      if (isModal && sgObligation(text, all[j][0], all[j][1])) continue;
      if (sgForecast(text, all[j][0], all[j][1]) || sgNoGuess(text, all[j][0], all[j][1])) continue;
      if (sgLocalAck(text, all[j][1])) continue; // a hedge its own sentence labels honest, after it, is not a guess
      var hit = { text: text.slice(all[j][0], all[j][1]), at: all[j][0], promised: all[j][1] <= lastPromise };
      if (!hit.promised) return hit;
      if (covered === null) covered = hit;
    }
  }
  return covered;
}

// The hit sits on a line, or under a heading or labelled line of its section, that frames it as an expectation or a plan.
function sgFramed(text, at) {
  var label = ah.cfg('speculation_guard.frame_label');
  var prefix = new RegExp(ah.cfg('speculation_guard.frame_line_prefix').replace('LABEL', label), 'i');
  var heading = new RegExp(ah.cfg('speculation_guard.frame_heading'));
  var headingLabel = new RegExp(ah.cfg('speculation_guard.frame_heading_label').replace('LABEL', label), 'i');
  var inline = new RegExp(ah.cfg('speculation_guard.frame_inline'), 'i');
  var ls = at === 0 ? 0 : text.lastIndexOf('\n', at - 1) + 1, le = text.indexOf('\n', at);
  var line = text.slice(ls, le < 0 ? text.length : le);
  if (prefix.test(line) || inline.test(line)) return true;
  var blank = 0, before = text.slice(0, ls).split('\n');
  for (var i = before.length - 1; i >= 0; i--) {
    var l = before[i];
    if (!l.trim()) { blank++; if (blank >= 2) return false; continue; }
    blank = 0;
    var h = heading.exec(l);
    if (h) return headingLabel.test(h[1].trim());
    if (prefix.test(l)) return true;
  }
  return false;
}

// {hash, blocks, pending} of the session's state file (nothing blocked yet when it is absent, empty, not JSON, over the read cap or
// one the script cannot parse exactly: counted).
function sgPrior(path) {
  var none = { hash: '', blocks: 0, pending: null };
  var f = jx.read(path);
  if (f.big) { ah.unable('speculation-guard:state_big'); return none; }
  if (f.text === undefined) return none;
  var t = f.text.trim();
  if (!t) return none;
  var r = jx.parse(t);
  if (r.unsure) { ah.unable('speculation-guard:state_unsure'); return none; }
  if (r.invalid) return none;
  var v = r.v;
  if (v && typeof v === 'object') {
    var pending = null;
    if (jx.isObj(v.pending) && typeof v.pending.h === 'string' && typeof v.pending.source === 'string') pending = { h: v.pending.h, source: v.pending.source };
    return Object.assign({}, v, { hash: typeof v.hash === 'string' ? v.hash : '', blocks: typeof v.blocks === 'number' && Number.isFinite(v.blocks) ? v.blocks : 0, pending: pending });
  }
  // a legacy file holding just a hash (or any other JSON scalar): the whole text is the blocked hash
  return { hash: t, blocks: 0, pending: null };
}

function sgLog(home, line) {
  var rel = ah.cfg('paths.base_dir') + '/' + ah.cfg('speculation_guard.judge_log');
  var size = ah.fs.size(home + '/' + rel);
  // an append-only log cut at its cap, as Node does
  if (size !== null && size > ah.cfgNum('speculation_guard.judge_log_max_bytes')) ah.state.op(home, 'write', rel, '');
  ah.state.appendFile(rel, line);
}

function sgEntryLine(e, verdict) {
  return JSON.stringify({ ts: new Date(ah.clock.now()).toISOString(), backend: e.backend, reason: e.reason, ms: e.ms, confidence: e.confidence, regexVerdict: e.regexVerdict, verdict: verdict }) + '\n';
}

function sgSession(p, transcript) {
  if (p.session_id) {
    var t = typeof p.session_id;
    if (t !== 'string' && t !== 'number' && t !== 'boolean') ah.unable('speculation-guard:session_type');
    return String(p.session_id);
  }
  return ah.sha1(transcript).slice(0, 16);
}

function sgAsk(spec, p) {
  spec.sync = true;
  spec.full = true;
  spec.projectFrom = typeof p.cwd === 'string' ? p.cwd : undefined;
  return ah.jev.ask(spec);
}

function decide(p) {
  // HOME unset: Node's os.homedir() is the passwd home, and state, settings and skips live under it (adopted for the call, as the other guards do)
  if (ah.env.get(ah.cfg('env.home')) === null) {
    var nh = hookProc.nodeHome();
    if (nh.home === undefined) { ah.unable('speculation-guard:no_home', 'abandoned'); return 'allow'; }
    if (hookProc.testGuarded(nh.home)) { ah.unable('speculation-guard:home_test_guard', 'abandoned'); return 'allow'; } // the real home under a test marker is never touched
    ah.useHome(nh.home);
  }
  var home = ah.env.get(ah.cfg('env.home')) || ah.home();
  if (!home) { ah.unable('speculation-guard:no_home', 'abandoned'); return 'allow'; } // no home: no state to read or write
  if (!ah.settings.bool('speculation_guard.setting')) return 'allow';
  if (p === null || typeof p !== 'object') p = {};
  var transcript = typeof p.transcript_path === 'string' ? p.transcript_path : '';
  if (!transcript) return 'allow';
  var readable = transcript.charAt(0) === '/';
  if (!readable) ah.unable('speculation-guard:relative_transcript'); // Node resolves it against its own directory; here it reads nothing
  var sessionRaw = sgSession(p, transcript);
  var stateName = ah.cfg('speculation_guard.state_prefix') + sessionRaw.replace(/[^A-Za-z0-9_.-]/g, '_') + ah.cfg('replykit.json_ext');
  var stateDir = ah.cfg('replykit.state_dir');
  var stateRel = stateDir + '/' + stateName;

  var payloadText = typeof p.last_assistant_message === 'string' && p.last_assistant_message.trim() ? p.last_assistant_message : null;
  var mask = ah.text.maskQuoted;
  var tailLines, asstLines;
  // the lines lastAssistant reads: entries that name `assistant` (or spell it with an escape); the host hands over just those
  function assistantLines() {
    if (asstLines === undefined) asstLines = readable ? rp.lines(transcript, ah.cfgNum('speculation_guard.window_bytes'), ['assistant', 'agent_message', '\\u']) : null;
    return asstLines;
  }
  function fromTranscript(map) {
    var al = assistantLines();
    return al === null ? { text: null } : rp.lastAssistant(al, map);
  }
  var lastText;
  if (payloadText !== null) lastText = payloadText;
  else {
    var r = fromTranscript();
    if (r.unsure) { ah.unable('speculation-guard:reply_unsure', 'abandoned'); return 'allow'; } // the reply cannot be read exactly: nothing to judge
    if (r.text === null) return 'allow';
    lastText = r.text;
  }
  if (lastText === '') return 'allow';
  if (jx.loneSurrogate(lastText)) { ah.unable('speculation-guard:lone_surrogate'); lastText = ahWf(lastText); }
  var markerText;
  if (payloadText !== null) markerText = mask(payloadText);
  else {
    var m = fromTranscript(mask);
    if (m.unsure) ah.unable('speculation-guard:masked_unsure');
    markerText = m.unsure || m.text === null ? '' : m.text;
  }
  if (!markerText.trim()) markerText = lastText;
  var msgHash = ah.sha1(lastText);
  var prior = sgPrior(home + '/' + stateRel);
  var cap = blockCap.open(prior, transcript, 'speculation_guard.cap_scope', home, stateRel);
  prior = cap.state;
  var guard = ah.cfg('speculation_guard.guard_name');
  var skipped = ah.settings.skipped(guard);
  var jevOn = ah.jev.enabled();
  var loopSafe = msgHash === prior.hash || prior.blocks >= ah.cfgNum('speculation_guard.max_blocks');
  var inferenceOn = ah.settings.bool('speculation_guard.inference_setting');
  var jevText = null;
  if (jevOn && !loopSafe && !skipped) {
    // Jev reads the Stop payload's reply; without one, the transcript's last assistant text read WITHOUT the doubled nested message
    // (a text Node falls back from to the legacy one when the deduplicated read finds none)
    var jevFull = payloadText;
    if (jevFull === null) {
      var al2 = assistantLines();
      var dd = al2 === null ? { text: null } : rp.lastAssistant(al2, undefined, true);
      if (dd.unsure) ah.unable('speculation-guard:jev_reply_unsure');
      jevFull = dd.unsure || !dd.text ? lastText : dd.text;
    }
    if (jx.loneSurrogate(jevFull)) { ah.unable('speculation-guard:jev_lone_surrogate'); jevFull = ahWf(jevFull); }
    jevText = jx.sliceUnits(jevFull, ah.cfgNum('speculation_guard.jev_state_chars')); // a cut through a surrogate pair drops the half pair
  }
  var jevId = ah.cfg('speculation_guard.jev_id');

  // Use offsets only in the masked text that produced them. A promise to
  // check an earlier question is not evidence for a later assertion.
  var hit = skipped ? null : sgHit(markerText);
  var acknowledged = !skipped && (sgHasAck(lastText) || (hit === null ? sgT('speculation_guard.check_promise_re', 'i', lastText) : hit.promised));

  // outcome capture: the previous Stop's block is classified against THIS reply (before the skip check: a skip is itself one of the
  // outcomes), reported to the Jev decision log, and cleared so it is evaluated once
  if (prior.pending !== null) {
    var outcome = null;
    if (skipped) outcome = ah.cfg('speculation_guard.outcome_override');
    else if (acknowledged) outcome = ah.cfg('speculation_guard.outcome_evidence');
    else if (hit !== null) outcome = ah.cfg('speculation_guard.outcome_repeat');
    if (outcome !== null) ah.jev.recordOutcome(jevId, prior.pending.h, outcome, prior.pending.source, typeof p.cwd === 'string' ? p.cwd : null);
    if (!cap.backup()) return 'allow';
    ah.state.writeAtomic(stateRel, JSON.stringify(Object.assign({}, prior, { pending: null })));
  }
  if (skipped) return 'allow';

  var cited = false;
  if (hit !== null && !acknowledged) {
    if (tailLines === undefined) tailLines = readable ? rp.lines(transcript, ah.cfgNum('speculation_guard.window_bytes')) : null;
    cited = sgCites(lastText, tailLines);
  }
  var wouldBlock = hit !== null && !acknowledged && !cited;
  // the Stop gate: Jev is waited for only when the rule layer flagged a likely unverified claim (the predicate is speculation_guard.jev_gate)
  var gateMode = ah.cfg('speculation_guard.jev_gate');
  var flagged;
  if (gateMode === 'always') flagged = true;
  else if (gateMode === 'would_block') flagged = wouldBlock;
  else if (gateMode === 'hit') flagged = hit !== null;
  else {
    // `claim` (default; any other value too): a hedge hit, or an UNHEDGED completion claim ("all done", "fixed") that neither
    // acknowledges nor cites evidence (#310). Only the semantic judge can block the latter, so it is the one that must be asked.
    flagged = hit !== null;
    if (!flagged && !acknowledged && sgClaim(markerText)) {
      if (tailLines === undefined) tailLines = readable ? rp.lines(transcript, ah.cfgNum('speculation_guard.window_bytes')) : null;
      flagged = !sgCites(lastText, tailLines);
    }
  }

  // JEV: the speculation question (add-block). A confident "speculative" adds a block; any failure leaves the regex verdict.
  var entry = null, jevBlock = false, jevHash = '';
  if (jevOn && loopSafe) {
    entry = { backend: 'none', reason: 'loop-safe', ms: null, confidence: null, regexVerdict: wouldBlock };
  } else if (jevText !== null) {
    var d = sgAsk({
      id: jevId, state: jevText, trust: 'add_block', baseline: false, flagged: flagged, compare: wouldBlock, sessionId: sessionRaw, turnRefFrom: payloadText === null ? transcript : undefined,
      question: { type: 'noul', instructions: ah.cfg('speculation_guard.jev_instructions'), criteria: [['true', ah.cfg('speculation_guard.jev_true')], ['false', ah.cfg('speculation_guard.jev_false')]] },
    }, p);
    if (d === null) d = { jev: null, outcome: false, reason: null };
    if (d.jev === null) {
      if (d.reason) entry = { backend: 'jev→regex', reason: d.reason, ms: d.ms, confidence: null, regexVerdict: wouldBlock };
    } else if (d.outcome === true) {
      jevBlock = true;
      jevHash = d.hash;
      entry = { backend: 'jev', reason: 'confident', ms: d.ms, confidence: d.confidence, regexVerdict: wouldBlock };
    } else {
      entry = { backend: 'jev→regex', reason: d.confident === true ? 'confident-allow-untrusted' : 'low-confidence', ms: d.ms, confidence: d.confidence, regexVerdict: wouldBlock };
    }
  }
  function finish(v, verdict) {
    if (entry !== null) sgLog(home, sgEntryLine(entry, verdict));
    return v;
  }

  // Count each log-mode hit separately. Another path may still hold the reply.
  function counted(path, phrase) {
    ah.metric('speculation_hit', ['path', path, 'phrase', phrase.toLowerCase()]);
    ah.log(ah.cfg('speculation_guard.log_kind'), path + ': ' + text.clean(phrase));
  }
  if (jevBlock && ah.cfg('speculation_guard.mode_jev') !== 'block') { counted('jev', 'jev'); jevBlock = false; }

  var marker = null, hitAt = 0, inference = null;
  if (!jevBlock) {
    if (hit !== null && !acknowledged && !cited) { marker = hit.text; hitAt = hit.at; }
    else {
      // no hedge, or an honest one: the causal-claim scan (off unless guards.inferenceCheck is on) reads tool evidence
      if (!loopSafe && inferenceOn && inf.anyConnective(markerText)) {
        var evLines = readable ? rp.lines(transcript, ah.cfgNum('inference.window_bytes')) : null;
        if (evLines !== null) inference = inf.unsupported(markerText, evLines, lastText);
      }
      if (inference === null) return finish('allow', 'allow');
    }
  }
  if (loopSafe) return finish('allow', 'allow');

  // FRAMED EXPECTATION (relax-block): only for a genuine regex hit under a plan or expectation frame; Jev may turn that block into a
  // non-block, never add one.
  if (!jevBlock && marker !== null && jevOn && sgFramed(markerText, hitAt)) {
    sgLog(home, JSON.stringify({ ts: new Date(ah.clock.now()).toISOString(), event: 'trigger', id: ah.cfg('speculation_guard.jev_framed_id'), outcome: 'seen' }) + '\n');
    var fd = jevText === null ? null : sgAsk({
      id: ah.cfg('speculation_guard.jev_framed_id'), state: jevText, trust: 'relax_block', baseline: true, flagged: true, sessionId: sessionRaw, turnRefFrom: payloadText === null ? transcript : undefined,
      question: { type: 'noul', instructions: ah.cfg('speculation_guard.framed_instructions'), criteria: [['true', ah.cfg('speculation_guard.framed_true')], ['false', ah.cfg('speculation_guard.framed_false')]] },
    }, p);
    if (fd !== null && fd.outcome === false) return finish('allow', 'allow');
  }

  if (marker !== null && ah.cfg('speculation_guard.mode') !== 'block') { counted('words', marker); return finish('allow', 'allow'); }

  var pendingH = jevBlock ? (jevHash || msgHash) : msgHash;
  var source = jevBlock ? ah.cfg('speculation_guard.source_jev') : (inference !== null ? ah.cfg('inference.source') : ah.cfg('speculation_guard.source_regex'));
  var body = JSON.stringify(Object.assign({}, cap.blocked(), { hash: msgHash, blocks: prior.blocks + 1, pending: { h: pendingH, source: source } }));
  if (!cap.backup()) return finish('allow', 'allow');
  if (!ah.state.writeAtomic(stateRel, body)) return finish('allow', 'allow');
  ah.state.prune(ah.cfg('speculation_guard.prune_prefix'), stateName);
  var what = jevBlock ? ah.cfg('speculation_guard.msg_what_jev')
    : (inference !== null ? text.render(ah.cfg('inference.msg_what'), { sentence: inf.oneLine(inference.sentence, ah.cfgNum('inference.oneline_max')) }) : text.render(ah.cfg('speculation_guard.msg_what'), { marker: marker }));
  var reason = text.message('block', guard, { what: what, why: ah.cfg('speculation_guard.msg_why'), instead: ah.cfg('speculation_guard.msg_instead') });
  return finish({ exact: { code: 0, out: JSON.stringify({ decision: 'block', reason: reason }) + '\n', err: '' } }, 'block');
}
