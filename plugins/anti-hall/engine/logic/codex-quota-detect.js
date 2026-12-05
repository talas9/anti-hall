// check = "codex-quota-detect" (PostToolUse on Agent; advisory only). When a codex:codex-rescue Agent call comes back with a quota or
// rate-limit exhaustion message, it records the outage ONCE in the shared availability file instead of every lane rediscovering it on its
// next spawn, and says so. It fires only for an Agent whose subagent type names the Codex rescue seat, and scans the tool result
// (tool_response / tool_output, whichever the harness populates) for the quota message. A result whose text only V8's key order can fix, or
// a date only V8 reads exactly, records the default cooldown (counted). This script builds on codex-availability.js (script.includes). Mirrors hooks/codex-quota-detect.js.
// Keys and texts: codex_handover.toml (codex_handover.*).
'use strict';

// True when no object inside `v` has more than one key (so JSON.stringify gives Node's text whatever order the keys arrive in).
function cxOrderSafe(v) {
  if (Array.isArray(v)) return v.every(cxOrderSafe);
  if (v !== null && typeof v === 'object') { var ks = Object.keys(v); return ks.length <= 1 && ks.every(function (k) { return cxOrderSafe(v[k]); }); }
  return true;
}

// True when some string (a key or a value) anywhere in `v` could be part of a quota message.
function cxMentions(v) {
  if (typeof v === 'string') return !cxCannotMatch(v);
  if (Array.isArray(v)) return v.some(cxMentions);
  if (v !== null && typeof v === 'object') return Object.keys(v).some(function (k) { return !cxCannotMatch(k) || cxMentions(v[k]); });
  return false;
}

// The text the quota words are searched in: a string, '' for nothing.
function cxBlob(p) {
  var parts = [], skipped = false;
  var keys = ['tool_response', 'tool_output'];
  for (var i = 0; i < keys.length; i++) {
    var v = p[keys[i]];
    if (v === undefined || v === null) continue;
    if (typeof v === 'string') { parts.push(v); continue; }
    if (cxOrderSafe(v)) parts.push(JSON.stringify(v));
    else if (cxMentions(v)) { ah.unable('codex-quota-detect:key_order'); parts.push(JSON.stringify(v)); } // the host's key order is unknown: the text is searched in the order given
    else skipped = true;
  }
  // a part left out has an unknown length, which would move where the scan cap cuts the others
  if (skipped && parts.length > 0) ah.unable('codex-quota-detect:part_skipped');
  if (skipped) return '';
  var joined = parts.join('\n'), cap = cxN('detect_scan_cap');
  if (joined.length > cap) {
    var last = joined.charCodeAt(cap - 1);
    if (last >= 0xd800 && last <= 0xdbff) { ah.unable('codex-quota-detect:surrogate_cut'); return cxStripEcho(joined.slice(0, cap - 1), p); }
    return cxStripEcho(joined.slice(0, cap), p);
  }
  return cxStripEcho(joined, p);
}

// The result without the lines of the agent's own prompt (and their JSON-escaped forms): a result that echoes the brief back is not a quota message.
function cxStripEcho(blob, p) {
  var input = p.tool_input, prompt = jx.isObj(input) ? input.prompt : undefined;
  if (typeof prompt !== 'string' || prompt === '') return blob;
  var min = cxN('detect_echo_min_chars'), lines = prompt.split(/\r?\n/);
  for (var i = 0; i < lines.length; i++) {
    var l = lines[i].trim();
    if (l.length < min) continue;
    blob = blob.split(l).join('');
    var esc = JSON.stringify(l).slice(1, -1);
    if (esc !== l) blob = blob.split(esc).join('');
  }
  return blob;
}

// Parse only a complete JSON value at a harness text boundary. Prose and quoted examples are insufficient.
function cxResultObject(value) {
  if (jx.isObj(value)) return value;
  if (typeof value !== 'string') return null;
  var parsed = jx.parse(value);
  return !parsed.invalid && !parsed.unsure && jx.isObj(parsed.v) ? parsed.v : null;
}

// Scan result text values, preserving structured false error flags as successful metadata.
function cxResultFailure(value, key) {
  if (typeof value === 'string') {
    if (cxT('recovery_review_keys').indexOf(key) >= 0) return false; // review text is not a failure signal
    var object = cxResultObject(value);
    return object === null ? new RegExp(cxT('recovery_failure_re'), 'i').test(value) : cxResultFailure(object);
  }
  if (Array.isArray(value)) return value.some(function (v) { return cxResultFailure(v, key); });
  if (jx.isObj(value)) return Object.keys(value).some(function (k) { return cxResultFailure(value[k], k); });
  return false;
}

// The companion JSON result identifies an actual Codex thread and successful process status.
function cxSuccessfulResult(p) {
  if (p.is_error === true || p.tool_input.run_in_background === true) return false;
  var values = [p.tool_response, p.tool_output], success = false;
  if (values.some(function (v) { return cxResultFailure(v); })) return false;
  for (var i = 0; i < values.length; i++) {
    var value = values[i];
    if (cxMentions(value)) return false; // a skipped result part must never conceal quota evidence during recovery
    var wrapper = cxResultObject(value);
    if (wrapper === null) continue;
    var results = [wrapper];
    // Agent output and text content carry the companion's --json stdout. Never search inside arbitrary prose.
    if (wrapper.status !== 0 && wrapper.threadId === undefined) {
      results.push(cxResultObject(wrapper.output));
      if (Array.isArray(wrapper.content)) {
        for (var c = 0; c < wrapper.content.length; c++) {
          var block = wrapper.content[c];
          if (jx.isObj(block) && block.type === 'text') results.push(cxResultObject(block.text));
        }
      }
    }
    for (var n = 0; n < results.length; n++) {
      var r = results[n];
      if (r === null) continue;
      if (r.is_error === true || r.error) return false;
      if (r.status !== undefined && r.status !== cxT('recovery_completed_status') && r.status !== 0) return false;
      if (r.exit_code !== undefined && r.exit_code !== 0) return false;
      if (r.status === 0 && typeof r.threadId === 'string' && r.threadId.trim() !== '') success = true;
    }
  }
  return success;
}

function decide(p) {
  if (!ah.settings.bool('codex_handover.setting_quota_detect')) return 'allow';
  if (!jx.isObj(p) || p.tool_name !== 'Agent') return 'allow';
  var input = p.tool_input, sub = jx.isObj(input) ? (input.subagent_type || input.agentType || input.agent_type) : undefined;
  if (typeof sub !== 'string' || !new RegExp(cxT('rescue_re'), 'i').test(sub.trim())) return 'allow';
  var blob = cxBlob(p);
  if (blob === '' && !cxSuccessfulResult(p)) return 'allow';
  var hit = cxDetect(blob);
  if (hit === 'unsure') { ah.unable('codex-quota-detect:reason_unsure', 'abandoned'); return 'allow'; } // a reason cut through a surrogate pair: the text cannot match Node's
  if (hit === null) {
    if (cxSuccessfulResult(p)) {
      var successHome = cxHome();
      if (successHome !== null && cxRecoverQuota(successHome, ah.clock.now()) === null) ah.unable('codex-quota-detect:recovery_unsure');
    }
    return 'allow';
  }
  if (hit.dateUnsure) ah.unable('codex-quota-detect:date_unsure'); // a date only V8 reads exactly: the outage is recorded with the default cooldown
  var home = cxHome();
  if (home === null) { ah.unable('codex-quota-detect:no_home', 'abandoned'); return 'allow'; } // no usable home: no state to keep
  if (cxRecordQuota(home, hit.until, hit.reason, ah.clock.now()) === null) ah.unable('codex-quota-detect:record_unsure'); // the warning still goes out
  var until;
  if (hit.until) {
    try { until = new Date(hit.until).toISOString(); } catch (e) { return 'allow'; } // toISOString threw: the advisory is skipped, the record already written
  } else until = cxT('cooldown_default_label');
  var t = text.message('warn', cxT('quota_guard'), { what: text.render(cxT('quota_what'), { reason: hit.reason }), why: text.render(cxT('quota_why'), { until: until }), instead: cxT('quota_instead') });
  return { advisory: text.advisoryJson(cxT('quota_event'), t) };
}
