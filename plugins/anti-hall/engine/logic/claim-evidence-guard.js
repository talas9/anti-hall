// check = "claim-evidence-guard" (Stop, Claude, loop-safe; engine-only, no Node twin; GH #313). Two rules, each with its own switch:
// (1) claim needs evidence: a reply that asserts a result ("tests pass", "verified", "deployed", "is fixed") with no tool call this
// turn that could have produced it is held once; (2) pushed is not done: a reply that calls the work done after a push or PR created
// in this turn, with no later look at CI or the merge state, is held once. Almost no reply makes such a claim, so the reply text is
// tested first and the transcript is touched only for a hit: the engine's evidence walk (ah.transcript.evidenceWalk, shared with the
// claim ledger) counts the tool calls of the turn, and the host's tool-use scan (ah.transcript.toolUseScan) names the commands of
// the last N of them. Every claim is judged (up to claim_evidence.max_claims), and a count may also be backed from outside the turn's own calls: a
// runner line of an earlier run with no change after it, the last run in a helper's transcript, or the words of the agent the claim names. The same reply is held once, at most max_blocks times per owner turn (blockCap, as the speculation guard); stop_hook_active, subagents, Codex
// payloads (the evidence walk reads Claude transcripts only) and a script failure allow. A claim is judged per sentence: one that
// is negated, future/conditional, a rule or criterion statement, reported from someone else's words, or labelled honest is not a claim, but only
// when the suppressor is local to the claim (claim_evidence.suppress reach, reach_label): a second predicate between them ends its reach,
// an idiom ('once again', 'no doubt') covers nothing, and quote marks alone cover nothing. Each rule has its mode (claim_evidence.mode,
// mode_pushed, mode_push_failed): log counts the hit and allows, block holds the reply.
// Every pattern, list, number and text: claim_evidence.toml.
'use strict';

function ceCollapse(s) { return s.normalize('NFC').replace(/\s+/g, ' ').trim(); }

// The first hit [start, end] of any pattern of `list` in `t`, else null.
function ceAny(list, t, flags) {
  for (var i = 0; i < list.length; i++) {
    var r = ah.re.find(list[i], flags === undefined ? 'i' : flags, t);
    if (r) return r;
  }
  return null;
}

// The commands (strings) of the last `n` tool uses of the transcript, in order; null when the uses cannot be read.
function ceCommands(tp, n) {
  var items = ah.transcript.toolUseScan(tp, ah.cfgNum('claim_ledger.window_bytes'), ['tool_use'], ah.cfg('taskstate.tools_collect_keys'));
  if (items === null) return null;
  var uses = [];
  for (var i = 0; i < items.length; i++) {
    if (items[i].length < 2) continue; // Unresolved and null rows carry only a sentinel.
    var u = items[i][1];
    for (var j = 0; j < u.length; j++) uses.push(typeof u[j][2] === 'string' ? u[j][2] : '');
  }
  return uses.slice(Math.max(0, uses.length - n));
}

// The reply cut into sentences at claim_evidence.sentence_end_re (a hit that consumes nothing ends the cut).
function ceSentences(t) {
  return ceSentencesAt(t).map(function (x) { return x.s; });
}

// The sentences of `t` with the offset each starts at.
function ceSentencesAt(t) {
  var re = ah.cfg('claim_evidence.sentence_end_re'), out = [], rest = t, at = 0;
  for (;;) {
    var m = ah.re.find(re, 'i', rest);
    if (!m || m[1] <= 0) break;
    out.push({ s: rest.slice(0, m[0]), at: at });
    at += m[1];
    rest = rest.slice(m[1]);
  }
  out.push({ s: rest, at: at });
  return out;
}

// #972 wave 2: the text that governs a sentence starting at `at`: its paragraph (claim_evidence.paragraph_break_re) plus the nearest
// heading line (claim_evidence.heading_line_re) at or before the paragraph's start.
function ceScope(t, at) {
  var br = ah.cfg('claim_evidence.paragraph_break_re'), start = 0, end = t.length, off = 0;
  for (;;) {
    var m = ah.re.find(br, '', t.slice(off));
    if (!m || m[1] <= m[0]) break;
    var a = off + m[0], b = off + m[1];
    if (b <= at) start = b;
    else if (a >= at) { end = a; break; }
    off = b;
  }
  var head = '', lines = t.slice(0, start).split('\n');
  for (var i = lines.length - 1; i >= 0; i--) {
    if (ah.re.find(ah.cfg('claim_evidence.heading_line_re'), '', lines[i])) { head = lines[i]; break; }
  }
  // a list paragraph (claim_evidence.list_para_re) is governed by the line that leads into it, whatever its punctuation
  var lead = '';
  if (start > 0 && ah.re.find(ah.cfg('claim_evidence.list_para_re'), '', t.slice(start, end))) {
    var prev = t.slice(0, start).replace(/\s+$/, '').split('\n');
    lead = prev[prev.length - 1];
  }
  return head + '\n' + lead + '\n' + t.slice(start, end);
}

// #972 wave 2: the claim's paragraph or heading attributes the result to another agent AND says it was not verified here.
function ceAttributedUnverified(scope) {
  return scope !== '' && ceAny(ah.cfg('claim_evidence.attribution_res'), scope) !== null && ceAny(ah.cfg('claim_evidence.unverified_scope_res'), scope) !== null;
}

// True when the count at `hit` of sentence `k` is what several workers report, said to be unchecked: the speaker opens the claim's own sentence
// (claim_evidence.speech_before_re) or the sentence right before a bare 'On <part> N passed' (speech_next_re), and the text after the claim, in
// its paragraph, says those runs were not checked (speech_unchecked_re).
function ceSpeechUnchecked(scan, at, k, hit) {
  var says = function (n, end) { return ah.re.test(ah.cfg('claim_evidence.speech_before_re'), 'i', at[n].s.slice(0, end)); }, own = at[k].s.slice(0, hit[0]);
  var next = k > 0 && ah.re.test(ah.cfg('claim_evidence.speech_next_re'), 'i', own) && !ah.re.test(ah.cfg('claim_evidence.speech_next_not_re'), 'i', own);
  if (!says(k, hit[0]) && !(next && ah.re.findAll(ah.cfg('claim_evidence.passed_count_re'), 'i', at[k - 1].s).some(function (r) { return says(k - 1, r[0]); }))) return false;
  var rest = scan.slice(at[k].at + hit[1]), br = ah.re.find(ah.cfg('claim_evidence.paragraph_break_re'), '', rest);
  return ah.re.test(ah.cfg('claim_evidence.speech_unchecked_re'), 'i', br ? rest.slice(0, br[0]) : rest);
}

// `t` with every closed bracket (claim_evidence.bracket_re) blanked at its length: an aside does not end the clause it stands in ('until #1 and
// #2 (the repair) are merged').
function ceBlankBrackets(t) {
  var all = ah.re.findAll(ah.cfg('claim_evidence.bracket_re'), '', t), out = [], at = 0;
  for (var i = 0; i < all.length; i++) {
    out.push(t.slice(at, all[i][0]), ' '.repeat(all[i][1] - all[i][0]));
    at = all[i][1];
  }
  return out.join('') + t.slice(at);
}

// Where the text of `sent` that governs a claim found at `a` starts: after the last clause break before it (or `win` chars back, the nearer).
// With `plain` a closed bracket is read as written (its brackets break the clause); else it is blanked and does not end the clause.
// With guards.claimEvidenceStrict on, a comma (claim_evidence.clause_join_break_re) that closes an 'according to <source>' phrase (claim_evidence.clause_join_re) does not end the
// clause: the source still governs the words after its comma ('According to the PR body, the change is merged').
function ceStart(sent, a, plain) {
  var br = ah.cfg('claim_evidence.clause_break_re'), before = plain ? sent.slice(0, a) : ceBlankBrackets(sent.slice(0, a)), from = 0, off = 0, strict = ceStrict();
  for (;;) {
    var m = ah.re.find(br, 'i', before.slice(off));
    if (!m || m[1] <= m[0]) break;
    if (strict && ah.re.find(ah.cfg('claim_evidence.clause_join_break_re'), 'i', before.slice(off + m[0], off + m[1])) &&
        ah.re.find(ah.cfg('claim_evidence.clause_join_re'), 'i', before.slice(0, off + m[0]))) {
      off = off + m[1];
      continue;
    }
    from = off + m[1];
    off = from;
  }
  return Math.max(from, a - ah.cfgNum('claim_evidence.skip_window'));
}

// Switch guards.claimEvidenceStrict: the suppressor checks of GH #427 (compound or noun source words, filler openers, negated labels).
function ceStrict() { return ah.settings.bool('claim_evidence.sw_strict'); }

// Counter (guards.claimEvidenceTelemetry): a suppressor candidate the strict checks refused, by reason. A lost count never changes a decision.
function ceRejected(reason) {
  if (!ah.settings.bool('claim_evidence.sw_telemetry')) return;
  ah.metric('claim_evidence_suppressor_rejected', ['reason', reason]);
  ah.advisory('claim_evidence', 'rejected_' + reason);
}

// How far `gap` (the text between a suppressor and the claim) is from the claim: the number of counted words in it. Words of
// claim_evidence.gap_skip_re are free; every other word counts, so an unknown word uses up the reach instead of extending it; a word of
// gap_restart_re after a counted word means a second phrase, and the gap is out of every reach (Infinity).
function ceGapWords(gap) {
  var words = ah.re.findAll(ah.cfg('claim_evidence.gap_word_re'), 'i', gap), n = 0;
  for (var i = 0; i < words.length; i++) {
    var w = gap.slice(words[i][0], words[i][1]);
    if (n > 0 && ah.re.find(ah.cfg('claim_evidence.gap_restart_re'), 'i', w)) return Infinity;
    if (!ah.re.find(ah.cfg('claim_evidence.gap_skip_re'), 'i', w)) n++;
  }
  return n;
}

// True when some hit of a pattern of `list` in `head` ends within `reach` counted words of the end of `head` (where the claim starts)
// and is not an idiom (`row.idiom`, a regex key or absent, matched against the hit and the text after it: 'Once again ...', 'No doubt ...' cover nothing).
// With guards.claimEvidenceStrict on, three more checks refuse a hit (GH #427): `row.idiom_strict` (filler openers: 'If you ask', 'If true'),
// `row.noun_before` (a reporting verb that is a noun after an article: 'the reports') and `row.compound` (a source word that is the start of
// a compound: 'doc-string', 'report-card'); each refusal is counted in claim_evidence_suppressor_rejected {reason}.
function ceInReach(list, head, reach, row) {
  var strict = ceStrict();
  var idiom = row.idiom ? ah.cfg(row.idiom) : null;
  var filler = strict && row.idiom_strict ? ah.cfg(row.idiom_strict) : null;
  var noun = strict && row.noun_before ? ah.cfg(row.noun_before) : null;
  var comp = strict && row.compound ? ah.cfg(row.compound) : null;
  for (var i = 0; i < list.length; i++) {
    var all = ah.re.findAll(list[i], 'i', head);
    for (var j = 0; j < all.length; j++) {
      if (ceGapWords(head.slice(all[j][1])) > reach) continue;
      var from = head.slice(all[j][0]);
      if (idiom !== null && ah.re.find(idiom, 'i', from)) continue;
      if (filler !== null && ah.re.find(filler, 'i', from)) { ceRejected('filler_opener'); continue; }
      if (noun !== null && ah.re.find(noun, 'i', head.slice(0, all[j][0]))) { ceRejected('source_noun'); continue; }
      if (comp !== null && ah.re.find(comp, 'i', head.slice(all[j][1]))) { ceRejected('source_compound'); continue; }
      return true;
    }
  }
  return false;
}

// True when an honest label (claim_evidence.ack_res) in the claim's own sentence sits within reach_label counted words of the claim.
function ceLabelled(sent, hit) {
  var list = ah.cfg('claim_evidence.ack_res'), reach = ah.cfgNum('claim_evidence.reach_label'), strict = ceStrict();
  for (var i = 0; i < list.length; i++) {
    var all = rp.wordHits(list[i], 'i', sent);
    for (var j = 0; j < all.length; j++) {
      // GH #427: a label word that is itself negated ('not unverified') or used as a noun/aside ('unchecked boxes', 'unverified aside') is no label
      if (strict && (ah.re.find(ah.cfg('claim_evidence.ack_before_not_re'), 'i', sent.slice(0, all[j][0])) || ah.re.find(ah.cfg('claim_evidence.ack_after_not_re'), 'i', sent.slice(all[j][1])))) {
        ceRejected('label_not_a_label');
        continue;
      }
      var gap = all[j][1] <= hit[0] ? sent.slice(all[j][1], hit[0]) : all[j][0] >= hit[1] ? sent.slice(hit[1], all[j][0]) : '';
      if (ceGapWords(gap) <= reach) return true;
    }
  }
  // a label that closes the sentence as its own clause covers every claim before it ('...; unverified.')
  var tail = ah.re.find(ah.cfg('claim_evidence.trailing_label_re'), 'i', sent);
  return !!tail && tail[0] >= hit[1];
}

// Why a claim hit is not a claim, else null, as {reason, chain}. A suppressor covers a claim only when it is LOCAL to it: a row of
// claim_evidence.suppress whose list hits the claim's clause within that row's reach (counted words between the hit and the claim) and
// not as an idiom, the consequent of a claim a chain row covered (`prev`: {end, start} of that claim and of its clause), or an honest
// label next to the claim in its own sentence. A second predicate, an unknown connector or a second phrase between them ends the reach.
function ceReason(sent, hit, prev, relayed) {
  var sup = ah.cfg('claim_evidence.suppress'), from = ceStart(sent, hit[0], true), head = sent.slice(from, hit[0]);
  for (var i = 0; i < sup.length; i++) {
    if (relayed && sup[i].relay === true) continue; // a counted relay of a role is compared with the role's message (ceAttributedBacks)
    if (ceInReach(ah.cfg(sup[i].list), head, ah.cfgNum(sup[i].reach), sup[i])) return { reason: sup[i].reason, chain: sup[i].chain === true };
  }
  // the words before a closed bracket govern the claim only through claim_evidence.suppress_bracket ('until #1 (the repair) is merged')
  var past = ah.cfg('claim_evidence.suppress_bracket'), wide = ceBlankBrackets(sent.slice(0, hit[0])).slice(ceStart(sent, hit[0]));
  for (var w = 0; w < past.length; w++) {
    if (ceInReach(ah.cfg(past[w].list), wide, ah.cfgNum(past[w].reach), past[w])) return { reason: past[w].reason, chain: past[w].chain === true };
  }
  var aft = ah.cfg('claim_evidence.suppress_after'), tail = sent.slice(hit[1]);
  for (var a = 0; a < aft.length; a++) {
    if (aft[a].hit && !ah.re.find(ah.cfg(aft[a].hit), 'i', sent.slice(hit[0], hit[1]))) continue;
    var pl = aft[a].list ? ah.cfg(aft[a].list) : null, pre = aft[a].before ? ah.cfg(aft[a].before) : null, lead = sent.slice(0, hit[0]), ok = pre === null;
    for (var c = 0; pre !== null && c < pre.length && !ok; c++) ok = !!ah.re.find(pre[c], 'i', lead); // the claim must sit in a plan (a later list item or a Plan: line)
    if (ok && pl === null) return { reason: aft[a].reason, chain: false };
    for (var b = 0; ok && pl !== null && b < pl.length; b++) if (ah.re.find(pl[b], 'i', tail)) return { reason: aft[a].reason, chain: false };
  }
  if (prev !== null && prev.start === from && prev.end <= hit[0] && ceGapWords(sent.slice(prev.end, hit[0])) <= ah.cfgNum('claim_evidence.reach_consequent')) {
    return { reason: prev.reason, chain: true };
  }
  if (ceLabelled(sent, hit)) return { reason: ah.cfg('claim_evidence.ack_reason'), chain: false };
  return null;
}

// The offset where the paragraph that holds offset `at` starts (claim_evidence.paragraph_break_re).
function ceParaStart(t, at) {
  var br = ah.cfg('claim_evidence.paragraph_break_re'), start = 0, off = 0;
  for (;;) {
    var m = ah.re.find(br, '', t.slice(off));
    if (!m || m[1] <= m[0]) break;
    var b = off + m[1];
    if (b > at) break;
    start = b;
    off = b;
  }
  return start;
}

// GH #948: the claim sits in a relay: an attribution marker (claim_evidence.relay_res: 'Lane A reports', "<agent>'s mail says") stands before it in
// its own sentence, in the lead-in line of the list item it belongs to, or in the heading line directly above its paragraph (the heading or
// lead-in covers that one paragraph, never a later one), and no break (claim_evidence.relay_break_res: 'but', 'so', the replier's own 'I', 'my',
// a ';') comes between the marker and the claim. The text is another party's, so it is no claim of the replier's.
function ceRelayed(sent, a, scan, at) {
  var marks = ah.cfg('claim_evidence.relay_res'), brk = ah.cfg('claim_evidence.relay_break_res');
  if (!Array.isArray(marks) || !marks.length) return false;
  var text = sent.slice(0, a), item = ah.cfg('claim_evidence.list_para_re'), ps = ceParaStart(scan, at), gov = '';
  // the line right above the paragraph, when it is a heading
  var above = scan.slice(0, ps).replace(/\s+$/, '').split('\n'), head = above[above.length - 1];
  var lines = scan.slice(ps, at).split('\n');
  if (ah.re.find(item, '', sent)) {
    // a list item: the first non-item line above it in its paragraph is its lead-in
    for (var l = lines.length - 1; l >= 0; l--) {
      if (lines[l].trim() === '' || ah.re.find(item, '', lines[l])) continue;
      if (ceLineRelay(lines[l], marks)) gov = lines[l] + '\n';
      break;
    }
  }
  // a heading covers only when its relay verb ends the line ('Lane A reports:'); a verdict after it ('Codex review says GO:') covers nothing
  if (ps > 0 && ah.re.find(ah.cfg('claim_evidence.heading_line_re'), '', head) && ceLineRelay(head, marks)) gov = head + '\n' + gov;
  text = gov + text;
  var last = -1;
  for (var i = 0; i < marks.length; i++) {
    var all = ah.re.findAll(marks[i], 'i', text);
    for (var j = 0; j < all.length; j++) if (all[j][1] > last) last = all[j][1];
  }
  return last >= 0 && ceAny(brk, text.slice(last)) === null;
}

// True when an attribution right after the claim names who reported it (claim_evidence.relay_after_res): '... (worker report: ...)', '...,
// according to the helper'. Only the claim nearest before the marker (relay_break_res, relay_after_gap_res).
function ceRelayedAfter(sent, hit) {
  var tail = sent.slice(hit[1]), brk = ah.cfg('claim_evidence.relay_break_res').concat(ah.cfg('claim_evidence.relay_after_gap_res'));
  return ah.cfg('claim_evidence.relay_after_res').some(function (re) {
    var m = ah.re.find(re, 'i', tail);
    return m !== null && ceAny(brk, tail.slice(0, m[0])) === null;
  });
}

// True when the claim is a test result without a number and a role's possessive stands right before it ('The lane's tests pass'): it says what
// that role reports, so only a message of that role backs it (ceRoleBacks). A sentence in which the replier takes the floor (claim_evidence.own_voice_re) is the replier's own.
function ceRoleTests(sent, hit) {
  return ah.re.test(ah.cfg('claim_evidence.role_tests_hit_re'), 'i', sent.slice(hit[0], hit[1])) && ah.re.test(ah.cfg('claim_evidence.role_tests_before_re'), 'i', sent.slice(0, hit[0])) &&
    !ah.re.test(ah.cfg('claim_evidence.own_voice_re'), 'i', sent);
}

// True when the claim at `at` of the reply is an item of a list whose lead-in states a condition (claim_evidence.condition_lead_res: 'it merges
// only when:'): only plain words before the claim in its line, and no mark, own voice or 'done' in that line (claim_evidence.condition_item_re, condition_item_not_re).
function ceConditionItem(scan, at) {
  var g = ceLeadIn(scan, at);
  return g.lead !== '' && ceAny(ah.cfg('claim_evidence.condition_lead_res'), g.lead) !== null && ah.re.test(ah.cfg('claim_evidence.condition_item_re'), 'i', g.own) &&
    !ah.re.test(ah.cfg('claim_evidence.condition_item_not_re'), 'i', ceUnmarked(scan.slice(at - g.own.length).split('\n')[0]));
}

// A list line without its mark (claim_evidence.list_mark_re), so the number of a numbered item is no figure of its text.
function ceUnmarked(line) {
  var m = ah.re.find(ah.cfg('claim_evidence.list_mark_re'), '', line);
  return m ? line.slice(m[1]) : line;
}

// True when a relay marker (claim_evidence.relay_res) ends `line` (only claim_evidence.relay_line_end_re may follow it).
function ceLineRelay(line, marks) {
  var end = ah.cfg('claim_evidence.relay_line_end_re');
  for (var i = 0; i < marks.length; i++) {
    var all = ah.re.findAll(marks[i], 'i', line);
    for (var j = 0; j < all.length; j++) if (ah.re.test(end, '', line.slice(all[j][1]))) return true;
  }
  return false;
}

// A row's extra commands for this hit: a hit that matches `needs_hit` is also backed by a `needs_more` call that did not fail (a check
// script backs 'check passes').
function ceRowFor(row, quote) {
  if (typeof row.needs_hit !== 'string' || !ah.re.find(row.needs_hit, 'i', quote)) return row;
  return Object.assign({}, row, { more: row.needs_more });
}

// True when the number of the claim `hit` is the name of a thing by the text before it (claim_evidence.id_ref_hit_re, id_ref_res, id_ref_not_re).
function ceIdRef(before, hit) {
  if (!ah.re.test(ah.cfg('claim_evidence.id_ref_hit_re'), 'i', hit) || ah.re.test(ah.cfg('claim_evidence.id_ref_not_re'), 'i', before)) return false;
  return ah.cfg('claim_evidence.id_ref_res').some(function (r) { return ah.re.test(r.before, '', before) && ah.re.test(r.hit, '', hit); });
}

// True when `t` holds `name` with no letter, digit or dotted digit beside it.
function ceNamesId(t, name) {
  var edge = ah.cfg('claim_evidence.id_edge_re');
  for (var at = t.indexOf(name); at >= 0; at = t.indexOf(name, at + 1)) {
    if (!ah.re.test(edge, '', t.charAt(at - 1) + t.charAt(at)) && !ah.re.test(edge, '', t.charAt(at + name.length - 1) + t.charAt(at + name.length))) return true;
  }
  return false;
}

// The claims of the reply that are stated as fact, in text order, at most `max`. EVERY match of every row is judged on its own clause (a skip never reaches the rest
// of the sentence); a hit whose clause is negated, future/conditional, reported speech or a rule/criterion statement is passed over and
// pushed to `seen` as [reason, quote, claim id] for the log.
function ceFindClaims(scan, seen, max) {
  var out = [], rows = ah.cfg('claim_evidence.claims'), at = ceSentencesAt(scan), sents = at.map(function (x) { return x.s; });
  for (var k = 0; k < sents.length; k++) {
    var scoped = null; // whether the sentence's paragraph or heading marks its results as another agent's, unverified (computed once, on a hit)
    // every hit of every row, in text order, so a consequent follows the condition it depends on
    var hits = [];
    for (var i = 0; i < rows.length; i++) {
      var all = ah.re.findAll(rows[i].re, 'i', sents[k]);
      for (var j = 0; j < all.length; j++) {
        var hitText = sents[k].slice(all[j][0], all[j][1]);
        if (typeof rows[i].not_after === 'string' && (typeof rows[i].not_after_hit !== 'string' || ah.re.find(rows[i].not_after_hit, 'i', hitText)) && ah.re.find(rows[i].not_after, 'i', sents[k].slice(0, all[j][0]))) { seen.push([ah.cfg('claim_evidence.nonsoftware_reason'), sents[k].slice(all[j][0], all[j][1]), rows[i].id]); continue; }
        // a name, not a claim: the hit ends in a capitalised word that a capitalised word follows ('is Live Activity'); case-sensitive
        if (typeof rows[i].not_before === 'string' && (typeof rows[i].not_before_hit !== 'string' || ah.re.find(rows[i].not_before_hit, '', hitText)) && ah.re.find(rows[i].not_before, '', sents[k].slice(all[j][1]))) { seen.push([ah.cfg('claim_evidence.featurename_reason'), hitText, rows[i].id]); continue; }
        var ref = rows[i].counts === true && ceIdRef(sents[k].slice(0, all[j][0]), hitText);
        if (!ref) { hits.push([all[j][0], all[j][1], i]); continue; }
        // the number names a pull request, task or run: no count, and no claim when a review is what it passed (unless a check word stands beside it)
        if (!ah.re.test(ah.cfg('claim_evidence.id_check_before_re'), 'i', sents[k].slice(0, all[j][0])) && !ah.re.test(ah.cfg('claim_evidence.id_check_after_re'), 'i', sents[k].slice(all[j][1])) &&
            ah.re.test(ah.cfg('claim_evidence.id_review_after_re'), 'i', sents[k].slice(all[j][1]))) {
          seen.push([ah.cfg('claim_evidence.nonsoftware_reason'), hitText, rows[i].id]);
          continue;
        }
        hits.push([all[j][0] + hitText.search(/[a-z]+$/i), all[j][1], i, hitText]);
      }
    }
    hits.sort(function (x, y) { return x[0] - y[0] || x[2] - y[2]; });
    var prev = null;
    for (var h = 0; h < hits.length; h++) {
      var quote = sents[k].slice(hits[h][0], hits[h][1]), row = rows[hits[h][2]];
      // a claim with a count is never cleared by a relay: it is compared with what the named agent sent (claim.relayed)
      var idref = hits[h][3] !== undefined;
      var counted = row.counts === true && (ceClaimCount(quote) !== null || ceNearCount({ sent: sents[k], hit: hits[h], idref: idref }) !== null);
      var relay = ceRelayed(sents[k], hits[h][0], scan, at[k].at) || ceRelayedAfter(sents[k], hits[h]) ||
        (idref && ah.re.test(ah.cfg('claim_evidence.id_source_after_re'), 'i', sents[k].slice(hits[h][1]))), relayed = counted && relay;
      var why = ceReason(sents[k], hits[h], prev, relayed);
      if (why === null) {
        if (scoped === null) scoped = ceAttributedUnverified(ceScope(scan, at[k].at));
        if (scoped) why = { reason: ah.cfg('claim_evidence.attributed_reason'), chain: false };
      }
      if (why === null && row.counts === true && ceClaimCount(quote) !== null && ceSpeechUnchecked(scan, at, k, hits[h])) why = { reason: ah.cfg('claim_evidence.attributed_reason'), chain: false };
      if (why === null && !counted && relay) why = { reason: ah.cfg('claim_evidence.relay_reason'), chain: false };
      if (why === null && ceConditionItem(scan, at[k].at + hits[h][0])) why = { reason: ah.cfg('claim_evidence.condition_reason'), chain: false };
      if (why === null) {
        // words two rows share ('the process is live') are one claim: the first row's
        if (out.some(function (c) { return c.at === k && c.hit[1] > hits[h][0]; })) continue;
        out.push({ row: ceRowFor(row, quote), quote: quote, idref: idref, shown: hits[h][3] || quote, sent: sents[k], hit: [hits[h][0], hits[h][1]], at: k, off: at[k].at, scan: scan, relayed: relayed, role: !counted && ceRoleTests(sents[k], hits[h]) });
        if (out.length >= max) return out;
        continue;
      }
      seen.push([why.reason, quote, row.id]);
      if (why.chain && (prev === null || hits[h][1] > prev.end)) prev = { end: hits[h][1], start: ceStart(sents[k], hits[h][0], true), reason: why.reason };
    }
  }
  return out;
}

// The reply with its quote marks (claim_evidence.quote_mark_re) blanked, so a claim in quotes is judged like any other; an apostrophe
// inside a word stays.
function ceUnquote(t) {
  var all = ah.re.findAll(ah.cfg('claim_evidence.quote_mark_re'), 'i', t), out = '', at = 0;
  for (var i = 0; i < all.length; i++) {
    out += t.slice(at, all[i][0]) + ' ';
    at = all[i][1];
  }
  return out + t.slice(at);
}

// The reply with each quoted MENTION of a claim phrase blanked: a double-quoted span (claim_evidence.mention_span_re) that stands next to a
// noun naming a phrase or a verdict (claim_evidence.mention_before_re / mention_after_re: 'the "check passes" claim', 'the phrase "tests
// pass"') talks about those words, it does not assert them. A bare quoted claim ('CI is "green"') is no mention and stays judged.
function ceMaskMentions(t) {
  var spans = ah.re.findAll(ah.cfg('claim_evidence.mention_span_re'), '', t), out = '', at = 0;
  for (var i = 0; i < spans.length; i++) {
    var a = spans[i][0], b = spans[i][1];
    var reach = ah.cfgNum('claim_evidence.mention_reach'), left = t.slice(Math.max(0, a - reach), a), right = t.slice(b, b + reach);
    if (!ah.re.find(ah.cfg('claim_evidence.mention_before_re'), 'i', left) && !ah.re.find(ah.cfg('claim_evidence.mention_after_re'), 'i', right) &&
        !(ah.re.test(ah.cfg('claim_evidence.mention_cell_before_re'), '', left) && ah.re.test(ah.cfg('claim_evidence.mention_cell_after_re'), 'i', right))) continue;
    out += t.slice(at, a) + t.slice(a, b).replace(/[^\n]/g, ' ');
    at = b;
  }
  return out + t.slice(at);
}

// Telemetry: one engine-log line (claim_evidence.log_kind) per suppressed hit, at most claim_evidence.max_suppress_logs per reply.
function ceLogSuppressed(seen) {
  var n = Math.min(seen.length, ah.cfgNum('claim_evidence.max_suppress_logs'));
  for (var i = 0; i < n; i++) ah.log(ah.cfg('claim_evidence.log_kind'), text.render(ah.cfg('claim_evidence.msg_suppressed'), { reason: seen[i][0], claim: seen[i][2], quote: text.clean(seen[i][1]) }));
}

// Counters (guards.claimEvidenceTelemetry): the registered metrics and the advisory counters of `status`. A lost count never changes a decision.
function ceCountSuppressed(seen) {
  if (!ah.settings.bool('claim_evidence.sw_telemetry')) return;
  for (var i = 0; i < seen.length; i++) {
    ah.metric('claim_evidence_suppressed', ['reason', seen[i][0]]);
    ah.advisory('claim_evidence', 'suppressed_' + seen[i][0]);
  }
}

function ceCountFired(rule) {
  if (!ah.settings.bool('claim_evidence.sw_telemetry')) return;
  ah.metric('claim_evidence_fired', ['rule', rule]);
  ah.advisory('claim_evidence', 'fired_' + rule);
}

// The rows of a transcript this guard reads, from one bounded read: {uses, notes}. uses: every tool call in order as {id, name, cmd, input, out,
// err, aid, pos, rpos} (cmd '' for a call without one, out '' when the result is not in the window, aid the helper agent's id the host wrote,
// pos / rpos where the call and its result stand). notes: what other agents sent, as {kind, id, who, text, pos}, see ceNote.
function ceRows(path, bytes, needles) {
  var lines = ah.fs.tailLines(path, bytes, true, needles);
  if (lines === null) return null;
  // This reader uses raw file lines to join outputs to tool uses. Apply
  // the same outer-row policy as toolUseScan before collecting either.
  var skipped = ah.cfg('taskstate.skipped_row_types'), uses = [], res = {}, notes = [], pos = 0;
  for (var i = 0; i < lines.length; i++) {
    var e;
    try { e = JSON.parse(lines[i]); } catch (x) { continue; }
    if (!e || skipped.indexOf(e.type) >= 0) continue;
    pos++;
    var note = ceNote(e, pos);
    if (note !== null) { notes.push(note); continue; }
    var c = e.message && e.message.content;
    if (!Array.isArray(c)) continue;
    for (var j = 0; j < c.length; j++) {
      var b = c[j];
      if (!b || typeof b !== 'object') continue;
      pos++;
      if (b.type === 'tool_use') uses.push({ id: b.id, name: typeof b.name === 'string' ? b.name : '', cmd: b.input && typeof b.input.command === 'string' ? b.input.command : '', input: b.input, pos: pos });
      else if (b.type === 'tool_result') {
        // the host writes the spawned agent's id into the ROW's toolUseResult; the result text is the helper's own words
        var tur = e.toolUseResult && typeof e.toolUseResult === 'object' ? e.toolUseResult : {};
        res[b.tool_use_id] = { out: ceBlockText(b.content), err: b.is_error === true, aid: typeof tur.agentId === 'string' ? tur.agentId : '', tur: tur, rpos: pos };
      }
    }
  }
  uses.forEach(function (u) { var o = res[u.id] || { out: '', err: false, aid: '', rpos: u.pos }; u.out = o.out; u.err = o.err; u.aid = o.aid; u.tur = o.tur || {}; u.rpos = o.rpos; });
  return { uses: uses, notes: notes };
}

function ceBlockText(c) {
  return typeof c === 'string' ? c : Array.isArray(c) ? c.map(function (x) { return x && typeof x.text === 'string' ? x.text : ''; }).join('\n') : '';
}

// A row another agent caused: a task notice or peer mail, as a user row or a queued attachment, known by the origin the HOST wrote
// (claim_evidence.note_origins), never by its text: {kind, id, who, text, pos}, else null. who names the sender (the notice's summary, the
// mail's name fields); id is the first task id of a notice, which the host writes before the agent's own words. Orca mail has no origin and
// is read by ceOrcaMail.
function ceNote(e, pos) {
  var src = e.attachment && typeof e.attachment === 'object' ? e.attachment : e, o = src.origin, kinds = ah.cfg('claim_evidence.note_origins');
  var kind = o && typeof o === 'object' ? o.kind : o;
  if (kind === undefined || kind === null) return ceOrcaMail(e, src, kinds.mail, pos);
  if (typeof kind !== 'string' || (kind !== kinds.notice && kind !== kinds.mail)) return null;
  var t = ceBlockText(src === e ? e.message && e.message.content : src.prompt), who = '', id = '';
  if (kind === kinds.notice) {
    var im = ah.re.find(ah.cfg('claim_evidence.notice_id_re'), '', t), sm = ah.re.find(ah.cfg('claim_evidence.notice_who_re'), '', t);
    if (im) id = t.slice(im[0], im[1]).replace(/<[^>]*>/g, '').trim();
    // the session wrote the summary (its own name for the helper): a figure in it is no word of the helper's
    if (sm) { who = t.slice(sm[0], sm[1]).replace(/<[^>]*>/g, ' '); t = t.slice(sm[1]); }
  } else {
    var mm = ah.re.find(ah.cfg('claim_evidence.mail_who_re'), '', t);
    who = ah.cfg('claim_evidence.mail_who_fields').map(function (f) { return typeof o[f] === 'string' ? o[f] : ''; }).join(' ') + (mm ? ' ' + t.slice(mm[0], mm[1]) : '');
  }
  return { kind: kind, id: id, who: who, text: t, pos: pos };
}

// A message Orca delivered (claim_evidence.sw_orca_mail): a user row or queued prompt without an origin whose text OPENS with Orca's banner
// (claim_evidence.orca_mail_re), as peer mail of a sender that cannot be named (blind), else null. A tool result, an assistant row and a
// banner further inside a text are none.
function ceOrcaMail(e, src, kind, pos) {
  var c = src === e ? (e.type === 'user' && e.message ? e.message.content : null) : src.prompt;
  if (!c || !ah.settings.bool('claim_evidence.sw_orca_mail')) return null;
  if (Array.isArray(c) && c.some(function (b) { return b && b.type === 'tool_result'; })) return null;
  var t = ceBlockText(c), m = ah.re.find(ah.cfg('claim_evidence.orca_mail_re'), '', t);
  return m && m[0] === 0 ? { kind: kind, id: '', who: '', text: t.slice(m[1]), pos: pos, blind: true } : null;
}

// The evidence of one Stop, read at most once: the main transcript's rows, the helper runs already looked up (at most
// claim_evidence.max_helpers transcripts of claim_evidence.helper_window_bytes) and the last change to the work.
function ceStore(tp) { return { tp: tp, rows: undefined, helpers: {}, left: ah.cfgNum('claim_evidence.max_helpers') }; }

function ceMain(st) {
  if (st.rows === undefined) st.rows = ceRows(st.tp, ah.cfgNum('claim_ledger.window_bytes'), ['tool_use', 'tool_result'].concat(ah.cfg('claim_evidence.note_needles')));
  return st.rows;
}

// The last `n` tool calls of the main transcript (ceRows), or null when it cannot be read.
function ceTurnCalls(st, n) {
  var rows = ceMain(st);
  return rows === null ? null : rows.uses.slice(Math.max(0, rows.uses.length - n));
}

// `cmd` without the in-place seds (claim_evidence.edit_call_res) whose files are all bookkeeping files (sed_skip_path_res).
function ceWorkCmd(cmd) {
  var skip = ah.cfg('claim_evidence.sed_skip_path_res'), unsure = ah.cfg('claim_evidence.edit_unsure_re');
  var drop = ceSpans(ah.cfg('claim_evidence.edit_call_res'), cmd).filter(function (r) {
    if (!ah.re.test(ah.cfg('claim_evidence.edit_call_end_re'), '', cmd.slice(r[1]))) return false;
    var call = cmd.slice(r[0], r[1]), lead = ah.re.find(ah.cfg('claim_evidence.edit_call_lead_re'), '', call);
    if (lead !== null) call = call.slice(lead[1]);
    var args = ah.re.findAll(ah.cfg('claim_evidence.shell_word_re'), '', call).slice(1).map(function (w) { var a = call.slice(w[0], w[1]); return a.charAt(0) === '"' || a.charAt(0) === '\'' ? a.slice(1, -1) : a; })
      .filter(function (a) { return a !== '' && a.charAt(0) !== '-'; });
    return args.length > 1 && !ah.re.test(ah.cfg('claim_evidence.edit_script_unsure_re'), '', args[0]) &&
      args.slice(1).every(function (f) { return !ah.re.test(unsure, '', f) && ceAny(skip, f) !== null; });
  });
  return ceCut(cmd, drop, ' ');
}

// Where the last change to the work stands (an edit tool that did not fail, or a shell command of claim_evidence.edit_cmd_res): a test run
// before it says nothing about the work as it is now.
function ceLastEdit(uses) {
  var tools = ah.cfg('claim_evidence.edit_tools'), cmds = ah.cfg('claim_evidence.edit_cmd_res'), last = -1;
  var fields = ah.cfg('claim_evidence.edit_path_fields'), skip = ah.cfg('claim_evidence.edit_skip_path_res');
  // a bookkeeping or temp file is no part of what a test run tested
  var kept = function (input) { return fields.some(function (f) { return input && typeof input[f] === 'string' && ceAny(skip, input[f]) !== null; }); };
  for (var i = 0; i < uses.length; i++) {
    if ((tools.indexOf(uses[i].name) >= 0 && !uses[i].err && !kept(uses[i].input)) || (uses[i].cmd !== '' && ceAny(cmds, ceWorkCmd(uses[i].cmd)) !== null)) last = uses[i].pos;
  }
  return last;
}

// The test runs among the shell results of `uses`, in the order the results came: [{pos, cmd, run}] with run as ceRunCounts. A result is a run
// when it holds a strict runner line, a failure beside a pass count, or a failure or error of a test command (claim_evidence.test_cmd_res).
function ceRuns(uses) {
  var tools = ah.cfg('claim_evidence.helper_evidence_tools'), runs = [];
  uses.slice().sort(function (a, b) { return a.rpos - b.rpos; }).forEach(function (u) {
    if (tools.indexOf(u.name) < 0 || (u.out === '' && !u.err)) return;
    var r = ceRunCounts(u.out), lines = Object.keys(r.full).length + Object.keys(r.part).length > 0;
    r.failed = r.failed || u.err;
    if (!lines && !(r.failed && (ceAny(ah.cfg('claim_evidence.test_cmd_res'), u.cmd) !== null || ceSpans(ah.cfg('claim_evidence.output_pass_res'), u.out).length))) return;
    runs.push({ pos: u.pos, cmd: u.cmd, run: r });
  });
  return runs;
}

// The LAST test run in a helper agent's OWN transcript (<dir>/<session>/subagents/agent-<id>.jsonl, claim_evidence.helper_transcript_tpl), as
// ceRunCounts; the agent id is one the host wrote (toolUseResult.agentId of the Agent call's row, or a notice's task id; claim_evidence.helper_agent_id_re,
// whole string), never an id in the helper's words (it could name a sibling). null when the id, the transcript or a run in it cannot be
// read, or the Stop's helper budget is spent: the claim stays held.
function ceHelperRun(st, agentId) {
  if (Object.prototype.hasOwnProperty.call(st.helpers, agentId)) return st.helpers[agentId];
  var idm = ah.re.find(ah.cfg('claim_evidence.helper_agent_id_re'), 'i', agentId);
  if (!idm || idm[0] !== 0 || idm[1] !== agentId.length || st.left <= 0) return null;
  var tp = st.tp, sl = tp.lastIndexOf('/'), dir = sl >= 0 ? tp.slice(0, sl) : '.', file = sl >= 0 ? tp.slice(sl + 1) : tp;
  var path = String(ah.cfg('claim_evidence.helper_transcript_tpl')).replace('{dir}', dir).replace('{session}', file.replace(/\.jsonl$/, '')).replace('{agent}', agentId);
  var sub = ceRows(path, ah.cfgNum('claim_evidence.helper_window_bytes'), ['tool_use', 'tool_result']);
  if (sub !== null) st.left--; // a background shell job sends a notice too, but has no transcript: it costs no read
  var runs = sub === null ? [] : ceRuns(sub.uses.slice(-ah.cfgNum('claim_evidence.helper_scan_calls')));
  st.helpers[agentId] = runs.length ? runs[runs.length - 1].run : null;
  return st.helpers[agentId];
}

// True when a test run (ceRunCounts) shows the claimed count (ceClaimCount): a run that did not fail and names N, or the same unequal ratio.
function ceRunShows(run, want) {
  if (run === null) return false;
  if (want.of !== null && want.of !== want.n) return run.part[want.n + '/' + want.of] === true;
  return !run.failed && run.full[want.n] === true;
}

// The count is on a runner line of a helper that reported by a task notice after the last change to the work (newest first). The notice only
// says which transcript to read: its prose clears nothing.
function ceHelperBacks(st, want) {
  var rows = ceMain(st);
  if (rows === null || !ah.settings.bool('claim_evidence.helper_evidence')) return false;
  var edit = ceLastEdit(rows.uses);
  for (var i = rows.notes.length - 1; i >= 0; i--) {
    if (rows.notes[i].pos > edit && rows.notes[i].id !== '' && ceRunShows(ceHelperRun(st, rows.notes[i].id), want)) return true;
  }
  return false;
}

// The words of a text that name someone: no filler (claim_evidence.attribution_filler_re), a closing 's dropped, lower case.
function ceNames(t) {
  var filler = ah.cfg('claim_evidence.attribution_filler_re'), poss = ah.cfg('claim_evidence.possessive_re');
  return ah.re.findAll(ah.cfg('claim_evidence.gap_word_re'), 'i', t).map(function (r) {
    var w = t.slice(r[0], r[1]), p = ah.re.find(poss, 'i', w);
    return (p ? w.slice(0, p[0]) : w).toLowerCase();
  }).filter(function (w) { return !ah.re.test(filler, 'i', w); });
}

// The line that leads into the list the claim's line belongs to: the nearest line above that is no list item, in the item's paragraph or, when
// the paragraph starts with the list, right above it. '' when the claim stands in no list item. {lead, own: the item's text before the claim}.
function ceLeadIn(scan, at) {
  var item = ah.cfg('claim_evidence.list_para_re'), from = scan.lastIndexOf('\n', at - 1) + 1, own = scan.slice(from, at);
  if (!ah.re.find(item, '', scan.slice(from).split('\n')[0])) return { lead: '', own: own };
  var ps = ceParaStart(scan, at), lines = scan.slice(ps, from).split('\n');
  for (var i = lines.length - 1; i >= 0; i--) if (lines[i].trim() !== '' && !ah.re.find(item, '', lines[i])) return { lead: lines[i], own: own };
  return { lead: scan.slice(0, ps).replace(/\s+$/, '').split('\n').pop(), own: own };
}

// Whom the claim's own sentence, or the line that leads into its list, names as the source of its result (claim_evidence.attribution_res, with
// no relay_break_res word between the two): {names, role}, names empty for a bare role ('the worker's run'), role true when the words name a
// role; null when nobody is named.
// A relayed claim is also sourced by the relay markers themselves (relay_res, relay_after_res), in its sentence, lead-in or heading.
function ceSource(claim) {
  var list = ah.cfg('claim_evidence.attribution_res');
  if (claim.relayed) list = list.concat(ah.cfg('claim_evidence.relay_res'), ah.cfg('claim_evidence.relay_after_res'));
  var own = ceSourceIn(claim.sent, claim.hit, list);
  if (own !== null) return own;
  var at = claim.off + claim.hit[0], g = ceLeadIn(claim.scan, at), lead = g.lead, mine = g.own;
  if (lead === '' && claim.relayed) {
    // the heading line directly above the claim's paragraph (ceRelayed)
    var ps = ceParaStart(claim.scan, at), head = claim.scan.slice(0, ps).replace(/\s+$/, '').split('\n').pop();
    if (ps > 0 && ah.re.find(ah.cfg('claim_evidence.heading_line_re'), '', head)) { lead = head; mine = claim.scan.slice(ps, at); }
  }
  if (lead === '') return null;
  var a = lead.length + 1 + mine.length;
  return ceSourceIn(lead + '\n' + mine + claim.quote, [a, a + claim.quote.length], list);
}

function ceSourceIn(sent, hit, list) {
  var brk = ah.cfg('claim_evidence.relay_break_res'), role = ah.cfg('claim_evidence.attribution_role_re');
  for (var i = 0; i < list.length; i++) {
    var all = ah.re.findAll(list[i], 'i', sent);
    for (var j = 0; j < all.length; j++) {
      var gap = all[j][1] <= hit[0] ? sent.slice(all[j][1], hit[0]) : sent.slice(hit[1], Math.max(hit[1], all[j][0]));
      var span = sent.slice(all[j][0], all[j][1]);
      if (ceAny(brk, gap) !== null || ah.re.test(ah.cfg('claim_evidence.attribution_none_re'), 'i', span)) continue;
      var words = ceNames(span);
      var names = words.filter(function (w) { return !ah.re.test(role, 'i', w); });
      if (words.length) return { names: names, role: names.length < words.length };
    }
  }
  return null;
}

// The pass counts another agent's words state, read from the lines that hold the figure `n`, without markup: {full, part}. A form that says
// less than 'N passed' (claim_evidence.note_bare_count_res, note_last_res, note_ratio_res) counts only in a message that shows no failure
// (ceNoteFails) and on a line that speaks of a run (not note_not_run_re); a bare ratio also needs a pass or runner word there (note_ratio_ok_re).
function ceNoteCounts(text0, row, n) {
  var full = {}, part = {}, k, fig = ah.cfg('claim_evidence.figure_re'), pass = ah.cfg('claim_evidence.output_pass_res').concat(ah.cfg('claim_evidence.note_count_res'), [row.re]), clean = !ceNoteFails(text0);
  if (ceUnfinished(text0)) return { full: full, part: part };
  ceOwnWords(text0).split('\n').forEach(function (line) {
    if (line.replace(/,/g, '').indexOf(String(n)) < 0) return;
    var r = ceRatios(line), p = ceNums(pass, fig, r.rest, undefined, true).map;
    for (k in r.part) part[k] = true;
    for (k in r.full) p[k] = true;
    var last = function (key, equal) {
      ceSpans(ah.cfg(key), r.rest).forEach(function (s) {
        var f = ceFigures(r.rest.slice(s[0], s[1]));
        if (f.length && (!equal || (f.length > 1 && f[f.length - 2] === f[f.length - 1]))) p[f[f.length - 1]] = true;
      });
    };
    if (clean && !ah.re.test(ah.cfg('claim_evidence.note_not_run_re'), 'i', line)) {
      Object.keys(ceNums(ah.cfg('claim_evidence.note_bare_count_res'), fig, r.rest, undefined, true).map).forEach(function (x) { p[x] = true; });
      last('claim_evidence.note_last_res', false);
      if (ah.re.test(ah.cfg('claim_evidence.note_ratio_ok_re'), 'i', line)) last('claim_evidence.note_ratio_res', true);
    }
    for (k in p) full[k] = true;
  });
  ceSuiteCounts(text0).forEach(function (x) { full[x] = true; });
  return { full: full, part: part };
}

// The equal ratios of a suite ('Client suite 265 of 265, clippy clean') in another agent's words (claim_evidence.note_suite_res): judged by the
// sentence, with a next one that goes on about it (note_not_run_lead_re) and any that says this suite was not run (note_suite_not_run_re), not by
// the line, and none when a failure of the message still stands.
function ceSuiteCounts(text0) {
  var t = ceOwnWords(text0), not = ah.cfg('claim_evidence.note_not_run_re'), out = [];
  if (ceAny(ah.cfg('claim_evidence.note_suite_res'), t) === null || ceNoteStillFails(text0)) return out;
  var list = ceCut(t, ah.re.findAll(ah.cfg('claim_evidence.note_sentence_re'), '', t), '\n').split('\n');
  list.forEach(function (s, i) {
    var next = list[i + 1] || '';
    if (ah.re.test(not, 'i', s) || (ah.re.test(ah.cfg('claim_evidence.note_not_run_lead_re'), 'i', next) && ah.re.test(not, 'i', next))) return;
    ceSpans(ah.cfg('claim_evidence.note_suite_res'), s).forEach(function (r) {
      var f = ceFigures(s.slice(r[0], r[1])), m = ah.re.find(ah.cfg('claim_evidence.note_suite_name_re'), '', s.slice(0, r[0]));
      var skipped = ah.cfg('claim_evidence.note_suite_not_run_re').split('{suite}').join(m === null ? '' : '|' + s.slice(m[0], m[1]).trim());
      if (f.length === 2 && f[0] === f[1] && !list.some(function (x) { return ah.re.test(skipped, 'i', x); })) out.push(f[0]);
    });
  });
  return out;
}

// `t` without the spans [start, end], the rest joined by `sep`.
function ceCut(t, spans, sep) {
  var out = [], at = 0;
  for (var i = 0; i < spans.length; i++) { out.push(t.slice(at, spans[i][0])); at = spans[i][1]; }
  out.push(t.slice(at));
  return out.join(sep);
}

// Another agent's words without markup (claim_evidence.note_markup_re).
function cePlain(t) { return ceCut(t, ah.re.findAll(ah.cfg('claim_evidence.note_markup_re'), '', t), ''); }

// As cePlain, without the failures that say nothing against the result (claim_evidence.note_other_fail_res: a counter-run that fails as it
// must, an earlier run), unless the piece says that tests still fail.
function ceOwnWords(text0) {
  return ah.cfg('claim_evidence.note_other_fail_res').reduce(function (t, re) {
    return ceCut(t, ah.re.findAll(re, 'i', t).filter(function (r) { return ceAny(ah.cfg('claim_evidence.note_still_fail_res'), t.slice(r[0], r[1])) === null; }), ' ');
  }, cePlain(text0));
}

// `t` without its zero counts and design terms of 'fail' (claim_evidence.note_zero_fail_re: '0 failed', 'fail-open').
function ceNoZeroFails(t) { return ceCut(t, ah.re.findAll(ah.cfg('claim_evidence.note_zero_fail_re'), 'i', t), ' '); }

// True when a payload of the message names an outcome other than success (claim_evidence.note_outcome_re, note_outcome_ok_re).
function ceUnfinished(text0) {
  return ceSpans([ah.cfg('claim_evidence.note_outcome_re')], text0).some(function (r) { return !ah.re.test(ah.cfg('claim_evidence.note_outcome_ok_re'), '', text0.slice(r[0], r[1])); });
}

// True when another agent's words show a failure: a payload whose outcome is no success (ceUnfinished), a count or line of a failed run (ceShowsFailure), or a failure word (claim_evidence.note_fail_res).
function ceNoteFails(text0) {
  var t = ceOwnWords(text0);
  return ceUnfinished(text0) || ceShowsFailure(t) || ceAny(ah.cfg('claim_evidence.note_fail_res'), ceNoZeroFails(t)) !== null;
}

// True when a figure of `t` is a fail count above 0 (claim_evidence.output_fail_res) or an unequal ratio.
function ceFailCount(t) {
  var bad = ceNums(ah.cfg('claim_evidence.output_fail_res'), ah.cfg('claim_evidence.figure_re'), t).map;
  return Object.keys(bad).some(function (k) { return Number(k) > 0; }) || Object.keys(ceRatios(t).part).length > 0;
}

// As ceNoteFails, for a message backing an 'all' or N of N count: only a failure that still stands. A failure of an earlier run
// (claim_evidence.note_earlier_fail_res, unless note_earlier_not_re; with a count only when a pass follows it) is left out; then a fail
// count, an unequal ratio, or a statement that tests fail (claim_evidence.note_still_fail_res).
function ceNoteStillFails(text0) {
  var t = ceOwnWords(text0), list = ah.cfg('claim_evidence.note_earlier_fail_res'), not = ah.cfg('claim_evidence.note_earlier_not_re');
  var pass = ah.cfg('claim_evidence.output_pass_res').concat(ah.cfg('claim_evidence.note_count_res'));
  for (var i = 0; i < list.length; i++) {
    t = ceCut(t, ah.re.findAll(list[i], 'i', t).filter(function (r) {
      var piece = t.slice(r[0], r[1]);
      return !ah.re.test(not, 'i', piece) && (!ceFailCount(piece) || ceAny(pass, t.slice(r[1])) !== null);
    }), ' ');
  }
  return ceUnfinished(text0) || ceFailCount(t) || ceAny(ah.cfg('claim_evidence.note_still_fail_res'), ceNoZeroFails(t)) !== null;
}

// What other agents sent: their notices and mail, and the returned reports of helper agents, each with its place in the transcript and the
// words of the call that started it: {notes, started}.
function ceNotesOf(rows) {
  var helpers = ah.cfg('claim_evidence.helper_result_tools'), fields = ah.cfg('claim_evidence.helper_who_fields'), notes = rows.notes.slice(), started = {};
  rows.uses.forEach(function (u) {
    if (helpers.indexOf(u.name) < 0 || u.err || u.aid === '') return;
    started[u.aid] = fields.map(function (f) { return u.input && typeof u.input[f] === 'string' ? u.input[f] : ''; }).join(' ');
    notes.push({ id: u.aid, who: '', text: u.out, pos: u.rpos });
  });
  return { notes: notes, started: started };
}

// True when every piece of a command is a read of a message (claim_evidence.note_read_res), a piece that prints nothing beside it
// (note_read_quiet_re) or a filter it is piped into (note_read_filter_res), and at least one is a read: nothing else can have printed.
function ceReadsMessages(cmd) {
  if (ceAny(ah.cfg('claim_evidence.note_read_not_res'), cmd) !== null) return false;
  var t = ceCut(cmd, ah.re.findAll(ah.cfg('claim_evidence.note_read_drop_re'), '', cmd), ' ');
  var pieces = ah.re.findAll(ah.cfg('claim_evidence.note_read_piece_re'), '', t), gap = ah.cfg('claim_evidence.note_read_gap_re'), at = 0, read = false;
  for (var i = 0; i < pieces.length; i++) {
    var sep = t.slice(at, pieces[i][0]), piece = t.slice(pieces[i][0], pieces[i][1]).trim();
    at = pieces[i][1];
    if (!ah.re.test(gap, '', sep)) return false;
    if (piece === '') continue;
    var bare = ceCut(piece, ah.re.findAll(ah.cfg('claim_evidence.note_read_prefix_re'), '', piece), '');
    if (ceAny(ah.cfg('claim_evidence.note_read_res'), bare) !== null) read = true;
    else if (!ah.re.test(ah.cfg('claim_evidence.note_read_quiet_re'), '', piece) && !(sep.trim() === '|' && ceAny(ah.cfg('claim_evidence.note_read_filter_res'), piece) !== null)) return false;
  }
  return read && ah.re.test(gap, '', t.slice(at));
}

// The messages the session read itself with a mailbox or PR command, as mail of a sender that cannot be named (blind, as ceOrcaMail).
function ceReadNotes(rows) {
  var tools = ah.cfg('claim_evidence.helper_evidence_tools'), esc = ah.cfg('claim_evidence.note_read_escape_re');
  return rows.uses.filter(function (u) { return tools.indexOf(u.name) >= 0 && !u.err && u.out !== '' && ceReadsMessages(u.cmd); })
    .map(function (u) { return { id: '', who: '', blind: true, text: ceCut(u.out, ah.re.findAll(esc, '', u.out), '\n'), pos: u.rpos }; });
}

// A role's tests ('the lane's tests pass'): the newest message of a role that gives a verdict on tests states a pass and no failure.
function ceRoleBacks(st) {
  var rows = ceMain(st);
  if (rows === null) return false;
  var notes = ceNotesOf(rows).notes.sort(function (a, b) { return b.pos - a.pos; });
  for (var i = 0; i < notes.length; i++) {
    if (ceNoteFails(notes[i].text)) return false;
    var said = ceAny(ah.cfg('claim_evidence.log_pass_res'), notes[i].text) !== null ||
      ceFindClaims(notes[i].text, [], ah.cfgNum('claim_evidence.max_claims')).some(function (c) {
        return c.row.counts === true && (ah.re.test(ah.cfg('claim_evidence.log_tests_re'), 'i', c.quote) || ceClaimCount(c.quote) !== null);
      });
    if (said) return true;
  }
  return false;
}

// An attributed count ('63 of 82 tests green by the builder's run'): the named agent's own notice, mail or returned report, or a message the
// session read (ceReadNotes), states the same count.
// A name picks the agents whose sender fields hold it; a bare role, or a role name no sender carries ('AH-worker'), any of them; a role with a
// qualifier no sender carries ('the server lane') the mail whose sender cannot be read (ceOrcaMail), never a readable sender with another name.
function ceAttributedBacks(st, claim, want) {
  var source = ceSource(claim), rows = source === null ? null : ceMain(st);
  if (rows === null) return false;
  var names = source.names;
  var all = ceNotesOf(rows), notes = all.notes.concat(ceReadNotes(rows)), started = all.started;
  // 'all' or N of N says nothing failed, so the whole message must show no failure, not only the line with the figure
  var whole = want.of === want.n || ah.re.test(ah.cfg('claim_evidence.all_claim_re'), 'i', claim.sent.slice(ceStart(claim.sent, claim.hit[0]), claim.hit[1]));
  var named = names.length === 0 ? notes : notes.filter(function (n) {
    var who = ceNames(n.who + ' ' + (started[n.id] || ''));
    return names.every(function (w) { return who.indexOf(w) >= 0; });
  });
  if (!named.length && names.every(function (w) { return ah.re.test(ah.cfg('claim_evidence.attribution_role_part_re'), 'i', w); })) named = notes;
  if (!named.length && source.role) named = notes.filter(function (n) { return n.blind === true; });
  return named.some(function (n) {
    if (whole && ceNoteStillFails(n.text)) return false;
    var c = ceNoteCounts(n.text, claim.row, want.n);
    if (want.of === null) return c.full[want.n] === true;
    return want.n === want.of ? c.full[want.n] === true : c.part[want.n + '/' + want.of] === true || c.full[want.n] === true;
  });
}

// True when a line of `t` says without negation, condition or question that `ref` ('#12') is merged. A line is cut at
// claim_evidence.merged_split_re, so '#12 merged, #13 open' says it of #12 only; a piece of bare refs belongs to the piece after it
// ('#12 and #13 are merged'), or before it when that opened with the word ('merged #12 and #13').
function ceSaysMerged(t, ref) {
  var word = ah.cfg('claim_evidence.merged_word_re'), refs = ah.cfg('claim_evidence.merged_ref_re'), bare = ah.cfg('claim_evidence.merged_bare_re'), split = ah.cfg('claim_evidence.merged_split_re');
  return t.split('\n').some(function (line) {
    if (line.indexOf(ref) < 0) return false;
    var cuts = ah.re.findAll(split, 'i', line), at = 0, held = [], prev = null;
    cuts.push([line.length, line.length]);
    for (var i = 0; i < cuts.length; i++) {
      var piece = line.slice(at, cuts[i][0]), own = ah.re.findAll(refs, 'i', piece), names = own.map(function (r) { return piece.slice(r[0], r[1]); });
      at = cuts[i][1];
      if (ah.re.test(bare, 'i', piece)) {
        if (prev !== null && names.indexOf(ref) >= 0) return true;
        held = held.concat(names);
        continue;
      }
      var m = ah.re.find(word, 'i', piece), yes = m !== null && !ah.re.test(ah.cfg('claim_evidence.merged_not_re'), 'i', piece.slice(0, m[0])) && !ah.re.test(ah.cfg('claim_evidence.merged_not_after_re'), 'i', line.slice(cuts[i][0] - piece.length + m[1]));
      if (yes && held.concat(names).indexOf(ref) >= 0) return true;
      prev = yes && own.length && own[0][0] > m[0] ? piece : null;
      held = [];
    }
    return false;
  });
}

// '#N is merged': every #N of the claim's sentence is called merged in peer mail or in a tool result (claim_evidence.merged_skip_tools echo the
// session's own words or number tasks, so they never count).
function ceMergedBacks(st, claim) {
  if (!ah.re.test(ah.cfg('claim_evidence.merged_word_re'), 'i', claim.quote)) return false;
  var spans = ah.re.findAll(ah.cfg('claim_evidence.merged_ref_re'), 'i', claim.sent), rows = ceMain(st);
  if (!spans.length || rows === null) return false;
  var skip = ah.cfg('claim_evidence.merged_skip_tools'), mail = ah.cfg('claim_evidence.note_origins').mail, texts = [];
  rows.notes.forEach(function (n) { if (n.kind === mail) texts.push(n.text); });
  rows.uses.forEach(function (u) { if (!u.err && u.out !== '' && skip.indexOf(u.name) < 0) texts.push(u.out); });
  return spans.every(function (r) {
    var ref = claim.sent.slice(r[0], r[1]);
    return texts.some(function (t) { return t.indexOf(ref) >= 0 && ceSaysMerged(t, ref); });
  });
}

// GH #376 (claim_evidence.log_read_counts): true when a read of a log or output file ran this turn (claim_evidence.log_read_res) and every
// figure of the claim is a whole number the output of such reads spells next to a pass / fail / test / check word
// (claim_evidence.output_pass_res, output_fail_res, output_bare_res: a line number, a version, a hash digit or a size is no count; 1 is not found inside 142; the figure in
// the prompt, in a command or in an earlier turn does not count). A helper agent's figure is backed only by a strict runner line (helper_runner_res) in a Bash result of the helper's own transcript (helper_evidence switch). The read verbs are matched case-sensitively (git's HEAD is not head). A claim with no figure: ceVerdictBacks.
function ceLogReadBacks(claim, st, tools) {
  if (!ah.settings.bool('claim_evidence.log_read_counts')) return false;
  var re = ah.cfg('claim_evidence.figure_re'), figs = ah.re.findAll(re, 'i', claim.quote);
  if (!figs.length) return ceVerdictBacks(claim, st, tools);
  if (st.log === undefined) st.log = ceLogCounts(st, tools);
  if (st.log === null) return false;
  var passHave = st.log.passed, clean = st.log.clean, part = st.log.part;
  var want2 = claim.row.counts === true ? ceClaimCount(claim.quote) : null;
  if (want2 !== null && want2.of !== null) {
    // 'N of M': N === M is a full pass, so only an output with no failure shows it; else N is the count
    return want2.n === want2.of ? clean[want2.n] === true : part[want2.n + '/' + want2.of] === true || passHave[want2.n] === true;
  }
  var seen = ceSaysAll(claim) ? clean : passHave;
  for (var q = 0; q < figs.length; q++) {
    var want = Number(claim.quote.slice(figs[q][0], figs[q][1]).replace(/,/g, ''));
    // the count of a run with failures counts only beside a statement of them
    if (!isFinite(want) || (seen === passHave && st.log.mixed[want] ? !ceFailureStated(claim, st.log.mixed[want]) : seen[want] !== true)) return false;
  }
  return true;
}

// A result without a figure ('all tests passed', 'the check passed') is backed by the newest verdict of the turn's shell results, when a log
// read shows it. Tests or a suite: a pass line of a runner (claim_evidence.log_pass_res) and no failure, on an output that hides nothing
// (ceReadWhole) and is not older than the last change to the work; a failure, a command that failed, or a later test script or log file read
// without a verdict ends the search. Checks: the rows of a checks table, one passed, none failing or pending, the named check's own row passed.
// A file read or a background task's output (claim_evidence.verdict_reads) never backs, it can only end the search. A build, a lint run or CI
// is never backed so (claim_evidence.log_tests_re, log_checks_re, log_remote_re).
function ceVerdictBacks(claim, st, tools) {
  var checks = ah.re.test(ah.cfg('claim_evidence.log_checks_re'), 'i', claim.quote), reads = ah.cfg('claim_evidence.log_read_res');
  if (!checks && (!ah.re.test(ah.cfg('claim_evidence.log_tests_re'), 'i', claim.quote) || ah.re.test(ah.cfg('claim_evidence.log_remote_re'), 'i', claim.sent))) return false;
  var all = ceTurnCalls(st, tools) || [], edit = ceLastEdit(all);
  var calls = all.filter(function (u) { return u.cmd !== '' || ceOutputRead(u); }).sort(function (a, b) { return b.rpos - a.rpos; });
  for (var i = 0; i < calls.length; i++) {
    var u = calls[i], read = u.cmd !== '' && ceAny(reads, u.cmd, '') !== null;
    var out = u.cmd !== '' ? u.out : ceUnnumber(u.out);
    var open = checks && ah.re.test(ah.cfg('claim_evidence.check_row_open_re'), 'i', out);
    if (checks) {
      if (open || ah.re.test(ah.cfg('claim_evidence.check_row_pass_re'), 'i', out)) {
        if (u.cmd === '' && !open) continue;
        return read && !open && !u.err && !ceReadCut(u.cmd) && ceNamedRowPassed(claim, out);
      }
      continue;
    }
    if (u.pos < edit || ceShowsFailure(out) || (u.err && !read)) return false;
    if (u.cmd === '') {
      if (ceAny(ah.cfg('claim_evidence.log_pass_res'), out) === null) return false;
      continue;
    }
    var own = ceOwnOutput(u.cmd, out), pass = !u.err && ceAny(ah.cfg('claim_evidence.log_pass_res'), own) !== null;
    if (pass && read) return ceReadWhole(u.cmd, own) && ceFiguresShown(claim, own);
    if (!pass && ((read && ah.re.find(ah.cfg('claim_evidence.log_file_re'), 'i', u.cmd)) || ceAny(ah.cfg('claim_evidence.test_script_res'), u.cmd) !== null)) return false;
  }
  return false;
}

// A call that shows a command's output without being a shell command (claim_evidence.verdict_reads: a read of a log file, a background task).
function ceOutputRead(u) {
  return ah.cfg('claim_evidence.verdict_reads').some(function (r) {
    return u.name === r.tool && (!r.path_re || (u.input && typeof u.input.file_path === 'string' && ah.re.test(r.path_re, 'i', u.input.file_path)));
  });
}

// The lines of a file read without their line numbers (claim_evidence.read_line_number_re).
function ceUnnumber(out) {
  var re = ah.cfg('claim_evidence.read_line_number_re');
  return out.split('\n').map(function (l) { var m = ah.re.find(re, '', l); return m ? l.slice(m[1]) : l; }).join('\n');
}

// The output without the lines whose text stands in the command itself ('echo "all tests passed"' proves nothing).
function ceOwnOutput(cmd, out) {
  return out.split('\n').filter(function (l) { return l.trim() === '' || cmd.indexOf(l.trim()) < 0; }).join('\n');
}

// The searches of a command (claim_evidence.grep_call_re), each as {flags, pattern}: its options, and its first other argument or those after
// -e, without quotes and in extended syntax (a basic one swaps its escaped and bare brackets, braces, '+', '?' and '|', bre_swap_re). The value of an option that takes one (grep_value_flag_re) is no pattern.
function ceSearches(cmd) {
  return ah.re.findAll(ah.cfg('claim_evidence.grep_call_re'), '', cmd).map(function (r) {
    var call = cmd.slice(r[0], r[1]), words = ah.re.findAll(ah.cfg('claim_evidence.shell_word_re'), '', call).map(function (w) { return call.slice(w[0], w[1]); });
    var flags = [], patterns = [], next = false;
    for (var i = 1; i < words.length; i++) {
      var w = words[i];
      if (w.charAt(0) === '-') {
        flags.push(w);
        next = ah.re.test(ah.cfg('claim_evidence.grep_pattern_flag_re'), '', w);
        if (!next && ah.re.test(ah.cfg('claim_evidence.grep_value_flag_re'), '', w)) i++;
        continue;
      }
      if (next || !patterns.length) patterns.push(w.charAt(0) === '"' || w.charAt(0) === '\'' ? w.slice(1, -1) : w);
      next = false;
    }
    var extended = ah.re.test(ah.cfg('claim_evidence.grep_extended_re'), '', call);
    return { flags: flags.join(' '), pattern: (extended ? patterns : patterns.map(ceExtended)).join('|') };
  });
}

// A basic search pattern in extended syntax.
function ceExtended(p) {
  var all = ah.re.findAll(ah.cfg('claim_evidence.bre_swap_re'), '', p), out = '', at = 0;
  for (var i = 0; i < all.length; i++) {
    out += p.slice(at, all[i][0]) + (all[i][1] - all[i][0] === 2 ? p.charAt(all[i][0] + 1) : '\\' + p.charAt(all[i][0]));
    at = all[i][1];
  }
  return out + p.slice(at);
}

// True when a search pattern matches one of `lines`; a pattern that cannot be judged (a variable or a construct of grep_unknown_re, or one
// that does not compile) gives `unknown`.
function ceMatches(search, lines, unknown) {
  if (ah.re.test(ah.cfg('claim_evidence.grep_unknown_re'), '', search.pattern)) return unknown;
  var flags = ah.re.test(ah.cfg('claim_evidence.grep_icase_re'), '', search.flags) ? 'i' : '';
  try {
    return lines.some(function (l) { return ah.re.test(search.pattern, flags, l); });
  } catch (e) {
    return unknown;
  }
}

// True when a command shows only a part of a file or of an output: a search, or head / tail (claim_evidence.head_tail_re).
function ceReadCut(cmd) { return ceSearches(cmd).length > 0 || ah.re.find(ah.cfg('claim_evidence.head_tail_re'), '', cmd) !== null; }

// True when what a log read shows would also show a failure: each search that selects the pass line can also match a failure
// (claim_evidence.grep_fail_res, or the output holds a zero fail count of its own, zero_fail_line_re) and shows whole lines of all matches
// (grep_partial_re); no inverted search drops one (failure_samples); such a search or a plain file read shows the pass line (plain_read_re);
// head / tail output holds the runner's full summary.
function ceReadWhole(cmd, out) {
  var zero = ah.re.find(ah.cfg('claim_evidence.zero_fail_line_re'), 'i', out) !== null, prefix = ah.cfg('claim_evidence.grep_prefix_re'), passed = [];
  out.split('\n').forEach(function (l) {
    if (ceAny(ah.cfg('claim_evidence.log_pass_res'), l) === null) return;
    var m = ah.re.find(prefix, '', l);
    passed.push(l);
    if (m) passed.push(l.slice(m[1]));
  });
  // a search inside $(...) is left out of the judging, and accounts for nothing
  var shown = ah.re.findAll(ah.cfg('claim_evidence.substitution_re'), '', cmd), top = '', at = 0, told = false;
  for (var s = 0; s < shown.length; s++) { top += cmd.slice(at, shown[s][0]) + ' '; at = shown[s][1]; }
  top += cmd.slice(at);
  var searched = ceSearches(top).every(function (g) {
    // a count or a file list shows no pass line; an inverted search must drop no failure; else only a search that selects the pass line matters
    if (ah.re.test(ah.cfg('claim_evidence.grep_count_re'), '', g.flags)) return true;
    if (ah.re.test(ah.cfg('claim_evidence.grep_invert_re'), '', g.flags)) return !ceMatches(g, ah.cfg('claim_evidence.failure_samples'), true);
    if (!ceMatches(g, passed, true)) return true;
    var fails = ceAny(ah.cfg('claim_evidence.grep_fail_res'), g.pattern) !== null && ceMatches(g, ah.cfg('claim_evidence.failure_only_samples'), false);
    if (ah.re.test(ah.cfg('claim_evidence.grep_partial_re'), '', g.flags) || !(zero || fails)) return false;
    if (ceMatches(g, passed, false)) told = true;
    return true;
  });
  // the pass line must come from something this command visibly read: such a search, or a file shown by cat, head, tail or sed
  if (!searched || !(told || ah.re.find(ah.cfg('claim_evidence.plain_read_re'), '', top) !== null)) return false;
  return ah.re.find(ah.cfg('claim_evidence.head_tail_re'), '', cmd) === null || ceAny(ah.cfg('claim_evidence.full_summary_res'), out) !== null;
}

// The check a claim names ('the full-suite check passed', 'the check `lint` passed'), read from the reply as written: the words of the claim
// that are no filler (claim_evidence.check_name_skip_re), else the word before it; '' when it names none.
function ceCheckName(claim) {
  var at = claim.off + claim.hit[0], before = claim.scan.slice(0, at).split('\n'), col = before[before.length - 1].length;
  var line = String(claim.raw).split('\n')[before.length - 1] || '', skip = ah.cfg('claim_evidence.check_name_skip_re');
  var words = function (t) { return ah.re.findAll(ah.cfg('claim_evidence.gap_word_re'), 'i', t).map(function (r) { return t.slice(r[0], r[1]); }); };
  var named = words(line.slice(col, col + claim.hit[1] - claim.hit[0])).filter(function (w) { return !ah.re.test(skip, 'i', w); });
  if (named.length) return named[named.length - 1];
  var last = words(line.slice(0, col)).pop();
  return last === undefined || ah.re.test(skip, 'i', last) ? '' : last;
}

// True when the claim names no check, or every row of the table (claim_evidence.check_row_re) that holds the name passed.
function ceNamedRowPassed(claim, out) {
  var name = ceCheckName(claim).toLowerCase();
  if (name === '') return true;
  var rows = out.split('\n').filter(function (l) { return ah.re.test(ah.cfg('claim_evidence.check_row_re'), '', l) && l.split('\t')[0].toLowerCase().indexOf(name) >= 0; });
  return rows.length > 0 && rows.every(function (l) { return ah.re.test(ah.cfg('claim_evidence.check_row_pass_re'), 'i', l); });
}

// True when a command output shows a failed test: a fail count above 0, an unequal ratio, or a fail line (claim_evidence.log_fail_res).
function ceShowsFailure(out) {
  var bad = ceNums(ah.cfg('claim_evidence.output_fail_res'), ah.cfg('claim_evidence.figure_re'), out).map;
  return Object.keys(bad).some(function (k) { return Number(k) > 0; }) || Object.keys(ceRatios(out).part).length > 0 || ceAny(ah.cfg('claim_evidence.log_fail_res'), out) !== null;
}

// The numbers a claim without a figure of its own has around it ('All 1,576 chat tests passed', 'the tests pass (148 each)') are on the
// output that backs it: one before the claim in its clause as a pass count, one after it anywhere.
function ceFiguresShown(claim, out) {
  var ratio = ceRatios(out), passed = ceNums(ah.cfg('claim_evidence.output_pass_res'), ah.cfg('claim_evidence.figure_re'), ratio.rest, undefined, true).map, all = ceFigures(out);
  var from = claim.sent.lastIndexOf(' ', ceStart(claim.sent, claim.hit[0])) + 1; // a clause cut inside '1,576' takes the whole number
  return ceLooseFigures(claim.sent.slice(from, claim.hit[0])).every(function (n) { return passed[n] === true || ratio.full[n] === true; }) &&
    ceLooseFigures(claim.sent.slice(claim.hit[1])).every(function (n) { return all.indexOf(n) >= 0; });
}

// The numbers of a text that stand as a word of their own: no version, hash, time or pull request.
function ceLooseFigures(t) {
  return ah.re.findAll(ah.cfg('claim_evidence.log_word_re'), '', t).map(function (r) { return t.slice(r[0], r[1]); })
    .filter(function (w) { return ah.re.test(ah.cfg('claim_evidence.log_word_figure_re'), '', w); }).map(function (w) { return Number(w.replace(/\D/g, '')); });
}

// What the log reads and helper runs of the last `tools` calls show, read once per Stop: {passed: counts seen, clean: those of an output with no
// failure, part: unequal ratios ('57/60'), mixed: the counts of a run with failures (ceMixedCounts)}, or null when the transcript cannot be read.
function ceLogCounts(st, tools) {
  var re = ah.cfg('claim_evidence.figure_re'), calls = ceTurnCalls(st, tools), reads = ah.cfg('claim_evidence.log_read_res');
  if (calls === null) return null;
  var passRes = ah.cfg('claim_evidence.output_pass_res'), failRes = ah.cfg('claim_evidence.output_fail_res');
  var bareRes = ah.cfg('claim_evidence.output_bare_res'), listRes = ah.cfg('claim_evidence.output_listing_res');
  var passHave = {}, clean = {}, part = {}, mixed = {};
  var helpers = ah.cfg('claim_evidence.helper_result_tools');
  for (var i = calls.length - 1; i >= 0; i--) { // newest first: the helper budget goes to the last ones
    if (helpers.indexOf(calls[i].name) >= 0) {
      // a helper agent's evidence is its OWN Bash output (the subagent transcript), never the prose it hands back; unreadable = no evidence
      if (calls[i].err || !ah.settings.bool('claim_evidence.helper_evidence')) continue;
      var hr = ceHelperRun(st, calls[i].aid), hk;
      if (hr !== null && !hr.failed) for (hk in hr.full) passHave[hk] = clean[hk] = true;
      continue;
    }
    if (calls[i].cmd === '' || ceAny(reads, calls[i].cmd, '') === null) continue;
    var ratio = ceRatios(calls[i].out), out = ratio.rest, p = ceNums(passRes, re, out, undefined, true), f = ceNums(failRes, re, out), bare = ceNums(bareRes, re, out, ceSpans(listRes, out));
    var failSeen = false, k;
    for (k in f.map) if (Number(k) > 0) failSeen = true;
    for (k in ratio.part) part[k] = failSeen = true;
    for (k in ratio.full) p.map[k] = true;
    var bad = ceMixedCounts(ceVerdictText(out));
    for (k in bad) if (passHave[k] !== true) mixed[k] = bad[k]; // the newest output that shows a count decides
    for (k in p.map) { passHave[k] = true; if (!failSeen) clean[k] = true; }
    // a bare "N tests" count says nothing about pass or fail: it backs a pass claim only when this output shows no failure
    if (!failSeen) for (k in bare.map) passHave[k] = clean[k] = true;
  }
  return { passed: passHave, clean: clean, part: part, mixed: mixed };
}

// The tool uses since the last OWNER prompt of the transcript, plus those of the `back` owner turns before it (claim_evidence.prev_turn_window,
// GH #948: a check run one turn earlier backs a recap). The evidence walk restarts its tool count at every user line that is
// no tool result, so a task notification, system reminder or teammate message that lands between a check and the reply made the
// check vanish ("no matching check run this turn"). A user line that matches block_cap.injected_re (the engine's list of non-owner
// text) is no turn boundary here. Only turns that start at an owner prompt seen in the window count (its cut-off oldest part never does).
// Returns the tool count of each owner turn in the window (oldest first), or null when the transcript cannot be read or holds no owner prompt.
function ceOwnerSegs(tp) {
  var lines = ah.fs.tailLines(tp, ah.cfgNum('claim_ledger.window_bytes'), true, ['tool_use', ah.cfg('claim_evidence.user_line_needle')]);
  if (lines === null) return null;
  var segs = [], injected = ah.cfg('block_cap.injected_re');
  for (var i = 0; i < lines.length; i++) {
    var e;
    try { e = JSON.parse(lines[i]); } catch (x) { continue; }
    var m = e && e.message, c = m && m.content;
    if (!m || (e.type !== 'user' && m.role !== 'user')) {
      if (segs.length && Array.isArray(c)) for (var a = 0; a < c.length; a++) if (c[a] && c[a].type === 'tool_use') segs[segs.length - 1]++;
      continue;
    }
    var text = typeof c === 'string' ? c : Array.isArray(c) ? c.map(function (b) { return b && b.type === 'tool_result' ? null : b && typeof b.text === 'string' ? b.text : ''; }).join('\n') : '';
    if (Array.isArray(c) && c.some(function (b) { return b && b.type === 'tool_result'; })) continue;
    if (!text.trim() || ah.re.find(injected, 'i', text)) continue;
    segs.push(0);
  }
  // no owner prompt in the window: the turn's start is unknown, so no earlier tool use may back the reply
  return segs.length ? segs : null;
}

// The sum of the last `back + 1` entries of `segs` (ceOwnerSegs).
function ceSumSegs(segs, back) {
  var sum = 0;
  for (var k = Math.max(0, segs.length - 1 - Math.max(0, back || 0)); k < segs.length; k++) sum += segs[k];
  return sum;
}

// claim_evidence.tool_evidence: true when a tool call of this turn that is not a shell command backs the claim by its OWN success result.
// A row names the claim ids it backs (claims), the tool's name (tool_re, matched case-sensitively against the tool_use name) and the
// result that tool must have returned (result_re, matched against the tool_result text of that very call, which the reply cannot write).
// An errored result never backs anything; the words of the reply and of the command line are never read.
function ceToolBacks(claim, st, tools) {
  var rows = ah.cfg('claim_evidence.tool_evidence');
  if (!Array.isArray(rows) || !rows.length) return false;
  var calls = ceTurnCalls(st, tools);
  if (calls === null) return false;
  for (var i = 0; i < calls.length; i++) {
    if (calls[i].err || !calls[i].name) continue;
    for (var r = 0; r < rows.length; r++) {
      if (rows[r].claims.indexOf(claim.row.id) < 0) continue;
      if (ah.re.find(rows[r].tool_re, '', calls[i].name) && ah.re.find(rows[r].result_re, 'i', calls[i].out)) return true;
    }
  }
  return false;
}

// spans of every pattern of a list in a text
function ceSpans(res, text) {
  var all = [];
  for (var j = 0; j < res.length; j++) all = all.concat(ah.re.findAll(res[j], 'i', text));
  return all;
}

// The whole numbers a text spells, in order.
function ceFigures(t) {
  return ah.re.findAll(ah.cfg('claim_evidence.figure_re'), 'i', t).map(function (r) { return Number(t.slice(r[0], r[1]).replace(/,/g, '')); });
}

// The count a claim states: {n, of} ('63 of 82 tests green' is 63 of 82; of is null without a ratio), or null when it states none.
function ceClaimCount(quote) {
  var f = ceFigures(quote);
  return f.length === 0 ? null : { n: f[0], of: f.length > 1 ? f[1] : null };
}

// The count that stands a few words before a test claim ('152 of 152 script tests pass', 'all 317 crew tests passed'), as ceClaimCount, or null.
// Only the words of the agent the claim names are compared with it (ceAttributedBacks). The number of a reference ('PR 12',
// claim_evidence.near_count_ref_re) or of an earlier statement ('3 branches merged and tests pass', near_count_not_re) is no count of the tests.
function ceNearCount(claim) {
  if (claim.idref) return null;
  var before = claim.sent.slice(0, claim.hit[0]), m = ah.re.find(ah.cfg('claim_evidence.near_count_re'), 'i', before);
  if (m === null) return null;
  var said = before.slice(m[0], m[1]);
  if (ah.re.test(ah.cfg('claim_evidence.near_count_ref_re'), 'i', before.slice(0, m[0])) || ah.re.test(ah.cfg('claim_evidence.near_count_not_re'), 'i', said)) return null;
  return ceClaimCount(said);
}

// The count that stands one plain word before a test claim ('all 40 parser tests passed', claim_evidence.one_word_count_re), as ceClaimCount,
// or null: only a runner line of a run with that count backs it (ceEarlierBacks).
function ceOneWordCount(claim) {
  if (claim.idref) return null;
  var before = claim.sent.slice(0, claim.hit[0]), m = ah.re.find(ah.cfg('claim_evidence.one_word_count_re'), 'i', before);
  if (m === null || ah.re.test(ah.cfg('claim_evidence.one_word_not_re'), 'i', before.slice(m[0]))) return null;
  return ceClaimCount(before.slice(m[0], m[1]));
}

// What the headline calls a claim: its row id, or claim_evidence.part_label for a count below its total ('261 of 263 tests passed').
function ceClaimLabel(claim) {
  var c = claim.row.counts === true ? ceClaimCount(claim.quote) : null;
  return c !== null && c.of !== null && c.n < c.of ? ah.cfg('claim_evidence.part_label') : claim.row.id;
}

// The pass ratios (claim_evidence.ratio_re) of a text: {full: {N} for N/N, part: {'N/M'} for unequal ones, rest: the text without them}, so
// '57/60 passed' is read neither as 60 nor as 57 passed.
function ceRatios(t) {
  var spans = ah.re.findAll(ah.cfg('claim_evidence.ratio_re'), 'i', t), full = {}, part = {}, rest = [], at = 0;
  for (var i = 0; i < spans.length; i++) {
    var f = ceFigures(t.slice(spans[i][0], spans[i][1]));
    if (f[0] === f[1]) full[f[0]] = true;
    else part[f[0] + '/' + f[1]] = true;
    rest.push(t.slice(at, spans[i][0]));
    at = spans[i][1];
  }
  rest.push(t.slice(at));
  return { full: full, part: part, rest: rest.join(' ') };
}

// One command output read as a test run: {full: the passed counts of its strict runner lines (claim_evidence.helper_runner_res, the part
// claim_evidence.helper_count_re names), part: its unequal ratios, failed: it shows a failure}.
function ceRunCounts(out) {
  var lines = ceSpans(ah.cfg('claim_evidence.helper_runner_res'), out), full = {}, part = {}, failed = false, k;
  for (var i = 0; i < lines.length; i++) {
    var piece = out.slice(lines[i][0], lines[i][1]), r = ceRatios(piece);
    for (k in r.full) full[k] = true;
    for (k in r.part) part[k] = failed = true;
    var c = ah.re.find(ah.cfg('claim_evidence.helper_count_re'), 'i', r.rest);
    if (c) full[ceFigures(r.rest.slice(c[0], c[1]))[0]] = true;
  }
  var bad = ceNums(ah.cfg('claim_evidence.output_fail_res'), ah.cfg('claim_evidence.figure_re'), out).map;
  for (k in bad) if (Number(k) > 0) failed = true;
  return { full: full, part: part, failed: failed };
}

// the whole numbers the spans of a pattern list spell in a text (only the first of each span with `first`); a span starting inside a skip
// span is left out
function ceNums(res, re, text, skip, first) {
  var map = {}, spans = ceSpans(res, text);
  for (var m = 0; m < spans.length; m++) {
    var gone = false;
    for (var s = 0; skip && s < skip.length; s++) if (spans[m][0] >= skip[s][0] && spans[m][0] < skip[s][1]) gone = true;
    if (gone) continue;
    var piece = text.slice(spans[m][0], spans[m][1]), nums = ah.re.findAll(re, 'i', piece);
    for (var k = 0; k < (first ? Math.min(1, nums.length) : nums.length); k++) map[Number(piece.slice(nums[k][0], nums[k][1]).replace(/,/g, ''))] = true;
  }
  return { map: map };
}

function ceAnyCmd(list, cmds) {
  for (var i = 0; i < cmds.length; i++) if (cmds[i] !== '' && ceAny(list, cmds[i]) !== null) return true;
  return false;
}

// Rule 2 on the commands of the turn: 'failed' when the LAST push of the turn errored (it published nothing, and no later look can clear
// that), 'unchecked' when something was pushed and nothing after the last push looked at CI or the merge state, else null.
// errs[i] is true for a push call that errored; an earlier failed push followed by a successful one is judged by the later push.
function cePushedUnchecked(cmds, errs) {
  var push = ah.cfg('claim_evidence.push_res'), last = -1, i;
  for (i = 0; i < cmds.length; i++) if (cmds[i] !== '' && ceAny(push, cmds[i]) !== null) last = i;
  if (last < 0) return null;
  if (errs[last] === true) return 'failed';
  return ceAnyCmd(ah.cfg('claim_evidence.state_res'), cmds.slice(last + 1)) ? null : 'unchecked';
}

// The commands of the last `n` tool uses and, per command, whether its call errored (errs[i]). The commands and the error flags come from
// the same list of calls (ceTurnCalls), so they cannot misalign. A push call errored when the host flagged it OR its output matches
// claim_evidence.push_failed_out_res (a rejected push whose exit code a `|| true` or a pipe hid). FAIL-OPEN: when ceTurnCalls cannot read
// the transcript the commands come from ceCommands with NO error flags, so an errored push is then not known and the old check applies.
function ceCommandsErr(st, n) {
  var calls = ceTurnCalls(st, n);
  if (calls === null) {
    var plain = ceCommands(st.tp, n);
    return plain === null ? null : { cmds: plain, errs: [] };
  }
  var push = ah.cfg('claim_evidence.push_res'), bad = ah.cfg('claim_evidence.push_failed_out_res'), cmds = [], errs = [];
  for (var i = 0; i < calls.length; i++) {
    var c = calls[i].cmd;
    cmds.push(c);
    // output is read only for a command with ONE push: an `a || b` chain of pushes ends with the exit code of the last, which the host flag carries
    var pushes = 0;
    for (var k = 0; c !== '' && k < push.length; k++) pushes += ah.re.findAll(push[k], 'i', c).length;
    errs.push(pushes > 0 && (calls[i].err || (pushes === 1 && ceAny(bad, calls[i].out) !== null)));
  }
  return { cmds: cmds, errs: errs };
}

// The commands as evidence: a push call that errored is blanked, so no evidence path (a claim row's needs) can be backed by it.
function ceEvidenceCmds(c) {
  return c.cmds.map(function (x, i) { return c.errs[i] === true ? '' : x; });
}

// The cells of one markdown table row (the outer pipes dropped).
function ceCells(line, pipe) {
  var t = line.trim();
  if (t.indexOf(pipe) === 0) t = t.slice(pipe.length);
  if (t.length >= pipe.length && t.slice(t.length - pipe.length) === pipe) t = t.slice(0, t.length - pipe.length);
  return t.split(pipe);
}

// claim_evidence.mask_table_header: the header row of a markdown table and its separator are labels, not statements, so a column named
// "Verified" or "Merged" is not a claim. Only a genuine header is masked: the first row of its table (the line above it holds no pipe),
// with a separator of as many cells, every cell of which is a label (claim_evidence.table_label_cell_re: a few words, no sentence
// punctuation). A body row, a row with an assertion in a cell, a lone pipe row and a rule line (`---`) are all still scanned. The line
// breaks stay, so nothing else moves.
function ceMaskTableHeader(text0) {
  if (!ah.settings.bool('claim_evidence.sw_mask_table_header')) return text0;
  var sep = ah.cfg('claim_evidence.table_sep_re'), pipe = ah.cfg('claim_evidence.table_pipe'), label = ah.cfg('claim_evidence.table_label_cell_re'), lines = text0.split('\n'), original = lines.slice();
  for (var i = 1; i < lines.length; i++) {
    if (!ah.re.test(sep, '', lines[i]) || lines[i - 1].indexOf(pipe) < 0) continue;
    if (i >= 2 && original[i - 2].indexOf(pipe) >= 0) continue; // the line above is a table row too: this one is a body row, not a header
    var head = ceCells(lines[i - 1], pipe);
    if (head.length !== ceCells(lines[i], pipe).length) continue;
    if (!head.every(function (c) { return ah.re.test(label, '', c); })) continue;
    lines[i - 1] = lines[i - 1].replace(/[^\s]/g, ' ');
    lines[i] = '';
  }
  return lines.join('\n');
}

// Counter (guards.claimEvidenceTelemetry): a claim let pass by evidence other than a command of its row.
function ceOk(metric, label, value) {
  if (ah.settings.bool('claim_evidence.sw_telemetry')) ah.metric(metric, [label, value]);
  return true;
}

// True when the words up to the claim's number say it is every test (claim_evidence.all_count_re): one failure then denies it.
function ceSaysAll(claim) {
  var before = claim.sent.slice(0, claim.hit[0]), f = ah.re.find(ah.cfg('claim_evidence.figure_re'), 'i', claim.quote);
  if (f !== null) return ah.re.test(ah.cfg('claim_evidence.all_count_re'), 'i', before + claim.quote.slice(0, f[0]));
  var near = ah.re.find(ah.cfg('claim_evidence.near_count_re'), 'i', before);
  return near !== null && ah.re.test(ah.cfg('claim_evidence.all_count_re'), 'i', before.slice(0, near[0]));
}

// True when the reply states, right beside the claim, that as many tests failed as one of `fails` says (claim_evidence.fail_after_res, fail_before_re).
function ceFailureStated(claim, fails) {
  var after = claim.scan.slice(claim.off + claim.hit[1]), before = claim.sent.slice(0, claim.hit[0]), said = [];
  ah.cfg('claim_evidence.fail_after_res').concat([ah.cfg('claim_evidence.fail_before_re')]).forEach(function (re, i, all) {
    var t = i === all.length - 1 ? before : after, m = ah.re.find(re, 'i', t);
    if (m !== null) said.push(t.slice(m[0], m[1]));
  });
  var words = ah.cfg('claim_evidence.fail_words'), passed = (ceClaimCount(claim.quote) || ceNearCount(claim) || { n: 0 }).n;
  return said.some(function (t) {
    var at = ah.re.find(ah.cfg('claim_evidence.fail_said_re'), 'i', t);
    if (at === null) return false;
    var c = t.slice(at[0], at[1]), figs = ceFigures(c), n = figs.length ? figs[0] : 0;
    if (!figs.length) ceNames(c).forEach(function (w) { if (words.indexOf(w) >= 0) n = words.indexOf(w) + 1; });
    return n > 0 && fails.indexOf(n) >= 0 && (figs.length < 2 || figs[1] === passed + n);
  });
}

// An output without the lines that name one passed test (claim_evidence.passed_test_line_res).
function ceVerdictText(out) {
  return out.split('\n').filter(function (l) { return ceAny(ah.cfg('claim_evidence.passed_test_line_res'), l) === null || ceAny(ah.cfg('claim_evidence.log_pass_res'), l) !== null; }).join('\n');
}

// The lines of `t` a match of one of the patterns `res` starts in, each once. The patterns match inside one line.
function ceLinesWith(res, t) {
  var at = {};
  ceSpans(res, t).forEach(function (r) { at[t.lastIndexOf('\n', r[0] - 1) + 1] = true; });
  return Object.keys(at).map(Number).sort(function (a, b) { return a - b; }).map(function (a) { var end = t.indexOf('\n', a); return t.slice(a, end < 0 ? t.length : end); });
}

// 'fail', 'pass' or '' (no verdict) of one output (`t`, its ceVerdictText), by the runner's summary: a failed summary anywhere,
// or a failure after the last pass line, is a failed run; what stands before a pass line is only what the tests printed. Without a pass line any failure counts.
function ceRunVerdict(t) {
  var last = -1;
  ceSpans(ah.cfg('claim_evidence.log_pass_res'), t).forEach(function (r) { last = Math.max(last, r[1]); });
  if (last < 0) return ceShowsFailure(t) ? 'fail' : '';
  var both = ceLinesWith(ah.cfg('claim_evidence.output_pass_res'), t).some(ceFailCount);
  return both || ceAny(ah.cfg('claim_evidence.run_fail_res'), t) !== null || ceShowsFailure('\n' + t.slice(last)) ? 'fail' : 'pass';
}

// The pass counts of an output (`t`, its ceVerdictText) that belong to a run with failures: {n: [its fail counts]}. The fail
// count stands on the same line or on its own line of the summary (claim_evidence.split_pass_re, split_fail_res); the lines of sum_line_re also give their sum.
function ceMixedCounts(t) {
  var re = ah.cfg('claim_evidence.figure_re'), passRes = ah.cfg('claim_evidence.output_pass_res').concat(ah.cfg('claim_evidence.partial_pass_res')), failRes = ah.cfg('claim_evidence.output_fail_res');
  var mixed = {}, sum = [0, 0], above = function (m) { return Object.keys(m).map(Number).filter(function (n) { return n > 0; }); };
  var add = function (n, fails) { mixed[n] = (mixed[n] || []).concat(fails); };
  var split = above(ceNums(ah.cfg('claim_evidence.split_fail_res'), re, t).map);
  ceLinesWith(passRes, t).forEach(function (l) {
    var p = Object.keys(ceNums(passRes, re, l, undefined, true).map), f = above(ceNums(failRes, re, l, undefined).map);
    if (p.length && ah.re.test(ah.cfg('claim_evidence.partial_pass_res')[0], 'i', l)) f = [ceFigures(l.slice(ah.re.find(ah.cfg('claim_evidence.partial_pass_res')[0], 'i', l)[0])).pop()];
    if (!f.length && ah.re.test(ah.cfg('claim_evidence.split_pass_re'), 'i', l)) f = split;
    if (f.length) p.forEach(function (n) { add(n, f); });
    if (p.length && ah.re.test(ah.cfg('claim_evidence.sum_line_re'), 'i', l)) { sum[0] += Number(p[0]); sum[1] += f.length ? f[0] : 0; }
  });
  if (sum[1] > 0) add(sum[0], [sum[1]]);
  return mixed;
}

// True when a command runs tests (claim_evidence.test_cmd_res, failed_script_res): one of its pieces does, and is no command that only names
// one (not_runner_re, a quoted text).
function ceRunsTests(cmd) {
  var texts = ah.re.findAll(ah.cfg('claim_evidence.shell_text_re'), '', cmd), tests = ah.cfg('claim_evidence.test_cmd_res').concat(ah.cfg('claim_evidence.failed_script_res'));
  var t = ceCut(cmd, texts.filter(function (r) { return !ah.re.test(ah.cfg('claim_evidence.shell_run_re'), '', cmd.slice(0, r[0])); }), ' ');
  return ah.re.findAll(ah.cfg('claim_evidence.command_piece_re'), '', t).some(function (r) {
    var piece = t.slice(r[0], r[1]);
    return !ah.re.test(ah.cfg('claim_evidence.not_runner_re'), 'i', piece) && ceAny(tests, piece) !== null;
  });
}

// The words of `t` that can name a build (claim_evidence.build_word_re), lower case.
function ceBuildWords(t) {
  return ah.re.findAll(ah.cfg('claim_evidence.build_word_re'), '', t).map(function (r) { return t.slice(r[0], r[1]).toLowerCase(); })
    .filter(function (w) { return !ah.re.test(ah.cfg('claim_evidence.build_filler_re'), 'i', w); });
}

// A build claim is backed by the newest read of a build's status (claim_evidence.build_status_re), when nothing that could change the state came
// after it and every line of the output is a clear success of a build or says nothing of a state (build_ok_re, build_meta_re). Every word of
// the claim's sentence that can name a build stands in the output. With other lines, all clearly unfinished (build_open_re), the claim must
// name a build that stands on success lines only, and go on to say that a build of the other lines is not finished (build_rest_open_re).
function ceStatusBacks(claim, st, tools) {
  var uses = ceTurnCalls(st, tools) || [], at = -1, ok = [], meta = [], open = [];
  uses.forEach(function (u, i) { if (u.cmd !== '' && ah.re.test(ah.cfg('claim_evidence.build_status_re'), 'i', u.cmd)) at = i; });
  if (at < 0 || uses[at].err) return false;
  var after = uses.slice(at + 1), quiet = ah.cfg('claim_evidence.build_after_tools'), edits = ah.cfg('claim_evidence.edit_tools');
  if (after.some(function (u) { return quiet.indexOf(u.name) < 0 && edits.indexOf(u.name) < 0; }) || ceLastEdit(after) >= 0) return false;
  var cut = ah.re.find(ah.cfg('claim_evidence.build_filter_re'), '', uses[at].cmd);
  if (cut !== null && ah.re.test(ah.cfg('claim_evidence.build_filter_not_re'), 'i', uses[at].cmd.slice(cut[0]))) return false;
  if (ah.re.test(ah.cfg('claim_evidence.build_bad_re'), 'i', uses[at].out)) return false;
  uses[at].out.split('\n').forEach(function (l) {
    (ah.re.test(ah.cfg('claim_evidence.build_ok_re'), 'i', l) ? ok : ah.re.test(ah.cfg('claim_evidence.build_meta_re'), 'i', l) ? meta : open).push(l);
  });
  if (!ok.length) return false;
  var done = ceBuildWords(ok.join('\n')), about = done.concat(ceBuildWords(meta.join('\n'))), left = ceBuildWords(open.join('\n'));
  var known = function (w) { return about.indexOf(w) >= 0; }, only = function (w) { return done.indexOf(w) >= 0 && left.indexOf(w) < 0; };
  var named = ceBuildWords(claim.sent.slice(0, claim.hit[0])), rest = claim.sent.slice(claim.hit[1]);
  if (!named.every(known) || (cut !== null && !named.length)) return false;
  if (!open.length) return ceBuildWords(rest).every(known);
  if (!open.every(function (l) { return ah.re.test(ah.cfg('claim_evidence.build_open_re'), 'i', l); })) return false;
  return named.some(only) && ah.re.test(ah.cfg('claim_evidence.build_rest_open_re'), 'i', rest) && ceBuildWords(rest).some(function (w) { return left.indexOf(w) >= 0 && done.indexOf(w) < 0; });
}

// One fact of a call (name) by fn, worked out once per Stop: every claim of a reply asks for it.
function ceFact(u, name, fn) {
  if (u.facts === undefined) u.facts = {};
  if (u.facts[name] === undefined) u.facts[name] = fn();
  return u.facts[name];
}

// True when a claim about tests is denied by the newest test run of the turn that shows a verdict (ceRunVerdict): that run failed. A run
// without a verdict is passed over, unless a later log read shows a pass. A count of the failed run stands when the reply
// states its failures beside it, and a sentence that says not all tests pass (fail_denies_not_re) is not denied.
function ceRunFailed(claim, st, tools) {
  if (tools <= 0 || claim.row.counts !== true || claim.row.status === true) return false;
  var n = ceClaimCount(claim.quote) || ceNearCount(claim);
  if ((n === null && !claim.idref && !ah.re.test(ah.cfg('claim_evidence.log_tests_re'), 'i', claim.quote)) || (n !== null && n.of !== null && n.of !== n.n)) return false;
  if (ah.re.test(ah.cfg('claim_evidence.fail_denies_not_re'), 'i', claim.sent.slice(0, claim.hit[1]))) return false;
  var uses = (ceTurnCalls(st, tools) || []).slice().sort(function (a, b) { return b.rpos - a.rpos; }), pass = false;
  for (var i = 0; i < uses.length; i++) {
    var u = uses[i], shown = function () { return ceFact(u, 'text', function () { return ceVerdictText(u.out); }); };
    var verdict = function () { return ceFact(u, 'verdict', function () { return ceRunVerdict(shown()); }); };
    if (u.cmd === '' || !ceFact(u, 'tests', function () { return ceRunsTests(u.cmd); })) {
      if (!pass && !u.err && ceFact(u, 'read', function () { return ceOutputRead(u) || (u.cmd !== '' && ceAny(ah.cfg('claim_evidence.log_read_res'), u.cmd, '') !== null); }) && verdict() === 'pass') pass = true;
      continue;
    }
    var v = verdict();
    if (v === '' && ah.re.test(ah.cfg('claim_evidence.empty_filter_cmd_re'), 'i', u.cmd) && ah.re.test(ah.cfg('claim_evidence.empty_filter_out_re'), '', u.out)) continue;
    if (v === 'fail' || u.err === true) {
      var fails = n === null || n.of !== null || ceSaysAll(claim) ? undefined : ceFact(u, 'mixed', function () { return ceMixedCounts(shown()); })[n.n];
      return fails === undefined || !ceFailureStated(claim, fails);
    }
    if (v === 'pass' || pass) return false;
  }
  return false;
}

// The count is on a strict runner line of the session's OWN shell results (the last claim_evidence.earlier_scan_calls calls, whatever the turn),
// from a run no change to the work and no failed run came after. With claim_evidence.log_read_counts off a read of a log is no run: only a
// command of the claim row's `needs` counts.
function ceEarlierBacks(st, want, needs) {
  if (st.runs === undefined) {
    var uses = ceTurnCalls(st, ah.cfgNum('claim_evidence.earlier_scan_calls'));
    if (uses === null) return false;
    var edit = ceLastEdit(uses);
    st.runs = ceRuns(uses).filter(function (x) { return x.pos >= edit; });
  }
  var runs = st.runs, reads = ah.settings.bool('claim_evidence.log_read_counts');
  for (var i = runs.length - 1; i >= 0 && !(runs[i].run.failed && want.of === null); i--) {
    if ((reads || ceAny(needs, runs[i].cmd) !== null) && ceRunShows(runs[i].run, want)) return true;
  }
  return false;
}

// A test result stated without a count by a recap: a command of its row that did not fail ran, and the work did not change after it.
function ceEarlierCmd(claim, st, tools) {
  var uses = ceTurnCalls(st, tools);
  if (uses === null) return true;
  var edit = ceLastEdit(uses);
  return uses.some(function (u) { return u.pos >= edit && !u.err && u.cmd !== '' && ceAny(claim.row.needs, u.cmd) !== null; });
}

// The helper agents the record shows as at work: for each, the words of the call that started it. A start is a background launch
// (claim_evidence.agent_launch_status) or a message that resumed one (agent_resume_fields); a later task notice of that id, or a stop call
// that names it (agent_stop_fields), ends it. A start before the read window is not seen.
function ceAgentsAtWork(rows) {
  var fields = ah.cfg('claim_evidence.helper_who_fields'), launch = ah.cfg('claim_evidence.agent_launch_status'), names = {}, marks = [];
  rows.uses.forEach(function (u) {
    if (u.err) return;
    if (u.aid !== '') names[u.aid] = fields.map(function (f) { return u.input && typeof u.input[f] === 'string' ? u.input[f] : ''; }).join(' ');
    if (u.tur.status === launch && u.aid !== '') marks.push({ pos: u.rpos, id: u.aid, on: true });
    ah.cfg('claim_evidence.agent_resume_fields').forEach(function (f) { if (typeof u.tur[f] === 'string') marks.push({ pos: u.rpos, id: u.tur[f], on: true }); });
    ah.cfg('claim_evidence.agent_stop_fields').forEach(function (f) { if (typeof u.tur[f] === 'string') marks.push({ pos: u.rpos, id: u.tur[f], on: false }); });
  });
  rows.notes.forEach(function (n) { if (n.id !== '') marks.push({ pos: n.pos, id: n.id, on: false }); });
  var on = {};
  marks.sort(function (a, b) { return a.pos - b.pos; }).forEach(function (m) {
    if (m.on) on[m.id] = names[m.id] || '';
    else delete on[m.id];
  });
  return Object.keys(on).map(function (a) { return on[a]; });
}

// 'The worker is still running': the record shows a helper agent at work whose start call holds every word that describes the worker: the words
// between its article (claim_evidence.agent_article_re) and 'worker'. A bare 'the worker' may be any of them; 'the deploy worker' of a site is
// none, and stays a claim about a process, as does any sentence that names a place where a program runs (claim_evidence.agent_place_re).
function ceAgentRunning(st, claim) {
  if (!ah.re.test(ah.cfg('claim_evidence.agent_live_hit_re'), 'i', claim.quote) || ah.re.test(ah.cfg('claim_evidence.agent_place_re'), 'i', claim.sent)) return false;
  var rows = ceMain(st);
  if (rows === null) return false;
  var before = claim.sent.slice(ceStart(claim.sent, claim.hit[0], true), claim.hit[0]), art = ah.re.findAll(ah.cfg('claim_evidence.agent_article_re'), 'i', before).pop();
  var said = (art ? before.slice(art[1]) : before).toLowerCase(), words = ah.re.findAll(ah.cfg('claim_evidence.agent_word_re'), '', said).map(function (r) { return said.slice(r[0], r[1]); });
  return ceAgentsAtWork(rows).some(function (who) { return words.every(function (w) { return ceNamesId(who.toLowerCase(), w); }); });
}

// True when the claim is backed: by the `tools` calls that count for this reply (cmds, as ceCommandsErr), or by a run of the session or a helper
// and by what other agents sent, whenever it came (ceEarlierBacks, ceHelperBacks, ceAttributedBacks, ceMergedBacks). In a recap the calls are
// earlier ones, so a test result (a `counts` row) needs the strict checks: a count its runner line, a bare one a run with no change after it.
function ceBacked(claim, st, tools, cmds, recap) {
  if (claim.role) return ceRoleBacks(st) ? ceOk('claim_evidence_source_ok', 'source', 'attributed') : false;
  if (claim.relayed) {
    var said = ceClaimCount(claim.quote) || ceNearCount(claim);
    return ceAttributedBacks(st, claim, said) ? ceOk('claim_evidence_source_ok', 'source', 'attributed') : false;
  }
  if (ceAgentRunning(st, claim)) return ceOk('claim_evidence_source_ok', 'source', 'attributed');
  var strict = recap && claim.row.counts === true;
  if (ceRunFailed(claim, st, tools)) tools = 0; // the own calls of the turn say the opposite: only a report or an earlier count can back
  if (tools > 0 && strict && ceClaimCount(claim.quote) === null && ceEarlierCmd(claim, st, tools)) return true;
  if (tools > 0 && !strict) {
    if (claim.row.more !== undefined && (ceTurnCalls(st, tools) || []).some(function (u) { return !u.err && u.cmd !== '' && ceAny(claim.row.more, u.cmd) !== null; })) return ceOk('claim_evidence_tool_ok', 'claim', claim.row.id);
    if (claim.row.needs.length === 0 || cmds === null || ceAnyCmd(claim.row.needs, ceEvidenceCmds(cmds))) return true;
    if (ceLogReadBacks(claim, st, tools)) return ceOk('claim_evidence_log_read_ok', 'claim', claim.row.id);
    if (ceToolBacks(claim, st, tools)) return ceOk('claim_evidence_tool_ok', 'claim', claim.row.id);
    if (claim.row.status === true && ceStatusBacks(claim, st, tools)) return ceOk('claim_evidence_log_read_ok', 'claim', claim.row.id);
  }
  var want = claim.row.counts === true ? ceClaimCount(claim.quote) : null;
  var run = want === null && claim.row.counts === true ? ceOneWordCount(claim) : want;
  if (run !== null && ceEarlierBacks(st, run, claim.row.needs)) return ceOk('claim_evidence_source_ok', 'source', 'earlier_run');
  if (want !== null && ceHelperBacks(st, want)) return ceOk('claim_evidence_source_ok', 'source', 'helper_run');
  var told = want === null && claim.row.counts === true ? ceNearCount(claim) : want;
  if (told !== null && ceAttributedBacks(st, claim, told)) return ceOk('claim_evidence_source_ok', 'source', 'attributed');
  if (ceMergedBacks(st, claim)) return ceOk('claim_evidence_source_ok', 'source', 'merged_line');
  return false;
}

function ceState(path) {
  var none = { hash: '', blocks: 0 };
  var f = jx.read(path);
  if (f.big || f.text === undefined) return none;
  var r = jx.parse(f.text.trim());
  if (r.unsure || r.invalid || !jx.isObj(r.v)) return none;
  return Object.assign({}, r.v, { hash: typeof r.v.hash === 'string' ? r.v.hash : '', blocks: typeof r.v.blocks === 'number' && isFinite(r.v.blocks) ? r.v.blocks : 0 });
}

function decide(p) {
  if (ah.env.get(ah.cfg('session.judge_child_env')) === ah.cfg('session.judge_child_on')) return 'allow';
  var r1 = ah.settings.bool('claim_evidence.sw_claim'), r2 = ah.settings.bool('claim_evidence.sw_pushed');
  if (!r1 && !r2) return 'allow';
  if (p === null || typeof p !== 'object' || p.stop_hook_active === true) return 'allow';
  if (ah.cfg('coordinator_work.agent_markers').some(function (k) { return p[k] !== undefined && p[k] !== null; }) || coordinator.isCodexPayload(p)) return 'allow';
  var guard = ah.cfg('claim_evidence.guard_name');
  if (ah.settings.skipped(guard)) return 'allow';
  var reply = typeof p.last_assistant_message === 'string' ? p.last_assistant_message : '';
  var tp = typeof p.transcript_path === 'string' ? p.transcript_path : '';
  if (!reply.trim() || !tp) return 'allow';

  // the cheap gate: the reply alone, with quoted text and code removed (and the table headers, which only label columns)
  var sreply = ceMaskTableHeader(reply);
  var scan = ah.text.maskQuoted(sreply), claims = [], done = false;
  if (r1) {
    // rule 1 reads quoted text too (quote marks out, code, fences and blockquotes still masked): a quote is covered only by a
    // reporting verb that opens its clause, never by its quote marks alone
    var seen = [], scan1 = ah.text.maskQuoted(ceUnquote(ceMaskMentions(sreply)));
    claims = ceFindClaims(scan1, seen, ah.cfgNum('claim_evidence.max_claims'));
    claims.forEach(function (c) { c.raw = reply; });
    // a claim that exists only inside code, a fence or a blockquote is suppressed (the masked scan cannot see it)
    if (!claims.length && scan1 !== sreply) {
      var raw = [], rawClaim = ceFindClaims(sreply, raw, 1)[0];
      if (rawClaim) seen.push([ah.cfg('claim_evidence.quoted_reason'), rawClaim.quote, rawClaim.row.id]);
    }
    ceLogSuppressed(seen);
    ceCountSuppressed(seen);
  }
  var ackedState = false, ackedFailed = false;
  if (r2) {
    done = ceAny(ah.cfg('claim_evidence.done_res'), scan) !== null;
    // an honest word about CI or the merge clears an unchecked push; only a "not pushed" / "push failed" word clears a failed push
    ackedState = ceAny(ah.cfg('claim_evidence.ack_pushed_res'), scan) !== null;
    ackedFailed = ceAny(ah.cfg('claim_evidence.ack_push_failed_res'), scan) !== null;
  }
  if (!claims.length && !done) return 'allow';

  // the transcript, for a hit only
  var tpOpen = hookProc.open(p, tp);
  var ev = ah.transcript.evidenceWalk(tpOpen, ah.cfgNum('claim_ledger.window_bytes'), reply);
  if (ev === null || ev.unsure || !ev.walked) return 'allow';
  var inLast = ev.lastText !== '' && ceCollapse(reply).indexOf(ceCollapse(ev.lastText)) >= 0;
  var tools = inLast ? ev.toolsThisTurn : ev.toolsAtEnd;
  var segs; // the owner turns' tool counts, read once (ceOwnerSegs)
  var recap = tools === 0, claim = null; // recap: this turn made no call since its last user row, so only earlier calls can back it
  if (claims.length && recap) { segs = ceOwnerSegs(tpOpen); var own = segs === null ? 0 : ceSumSegs(segs, 0); if (own > 0) tools = own; }
  var cmds = null, what = null, pushKind = null, st = ceStore(tpOpen);
  if (done && tools > 0) {
    cmds = ceCommandsErr(st, tools);
    var pushState = cmds === null ? null : cePushedUnchecked(cmds.cmds, cmds.errs);
    if (pushState === 'failed' && !ackedFailed) { what = ah.cfg('claim_evidence.msg_push_failed_what'); pushKind = 'failed'; }
    else if (pushState === 'unchecked' && !ackedState) { what = ah.cfg('claim_evidence.msg_pushed_what'); pushKind = 'unchecked'; }
  }
  if (what === null && claims.length) {
    // GH #948: a pure recap (this turn made no tool call at all) may be backed by the previous owner turn(s)' checks (claim_evidence.prev_turn_window);
    // a turn that made tool calls is backed by its own, never by an earlier turn's (edits since then may have broken what that turn checked)
    if (tools === 0 && ah.cfgNum('claim_evidence.prev_turn_window') > 0) {
      var since = segs === undefined ? null : segs === null ? null : ceSumSegs(segs, ah.cfgNum('claim_evidence.prev_turn_window'));
      if (since !== null && since > 0) { tools = since; cmds = null; }
    }
    // every claim is judged, not only the first: a proven result does not carry an invented one behind it
    for (var q = 0; q < claims.length && what === null; q++) {
      if (tools > 0 && cmds === null && claims[q].row.needs.length > 0) cmds = ceCommandsErr(st, tools);
      if (ceBacked(claims[q], st, tools, cmds, recap)) continue;
      claim = claims[q];
      what = text.render(ah.cfg('claim_evidence.msg_claim_what'), { claim: ceClaimLabel(claim), quote: text.clean(claim.shown) });
    }
  }
  if (what === null) return 'allow';
  var instead = pushKind === 'failed' ? ah.cfg('claim_evidence.msg_push_failed_instead') : pushKind === 'unchecked' ? ah.cfg('claim_evidence.msg_pushed_instead') : ah.cfg('claim_evidence.msg_claim_instead');
  // rule 1 names the check that would satisfy the claim row (its `check` text), so the hold says what to run, not only that it failed
  if (pushKind === null && claim !== null && typeof claim.row.check === 'string') {
    instead = text.render(ah.cfg('claim_evidence.msg_satisfy'), { check: claim.row.check });
  }
  ah.log(ah.cfg('claim_evidence.log_kind'), what);
  ceCountFired(pushKind === 'failed' ? 'push_failed' : pushKind !== null ? 'pushed' : 'claim');
  if (ah.cfg(pushKind === 'failed' ? 'claim_evidence.mode_push_failed' : pushKind !== null ? 'claim_evidence.mode_pushed' : 'claim_evidence.mode') !== 'block') return 'allow';

  // loop safety: the same reply once, a bounded number of holds per owner turn
  var home = ah.env.get(ah.cfg('env.home')) || ah.home();
  if (!home) return 'allow';
  var sid = (p.session_id && String(p.session_id)) || ah.sha1(tp).slice(0, 16);
  var stateName = ah.cfg('claim_evidence.state_prefix') + sid.replace(/[^A-Za-z0-9_.-]/g, '_') + ah.cfg('replykit.json_ext');
  var stateRel = ah.cfg('replykit.state_dir') + '/' + stateName;
  var hash = ah.sha1(reply);
  var cap = blockCap.open(ceState(home + '/' + stateRel), tp, 'claim_evidence.cap_scope', home, stateRel);
  var prior = cap.state;
  if (prior.hash === hash || prior.blocks >= ah.cfgNum('claim_evidence.max_blocks')) return 'allow';
  if (!cap.backup()) return 'allow';
  if (!ah.state.writeAtomic(stateRel, JSON.stringify(Object.assign({}, cap.blocked(), { hash: hash, blocks: prior.blocks + 1 })))) return 'allow';
  ah.state.prune(ah.cfg('claim_evidence.state_prefix'), stateName);
  var reason = text.message('block', guard, { what: what, instead: instead });
  return { exact: { code: 0, out: JSON.stringify({ decision: 'block', reason: reason }) + '\n', err: '' } };
}
