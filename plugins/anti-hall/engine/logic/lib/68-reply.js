// Reading a reply out of a transcript the way the Node Stop hooks do (D88 batch 6): the bounded tail as lines, the text of one
// entry (`collectTextFromEntry`, which reads a nested message again after its parent, so a text can appear twice) and the text of the
// last assistant entry. Shared by the reply checks (speculation-guard, speculation-judge).
'use strict';
var rp = {
  // The reply-length rule's reading of the owner's last real prompt, shared with afk-mode (afk.max_reply_*): detail, a plan, a design, a spec or
  // a report asked for (reply_length.detail_res) means a long reply is wanted.
  asked: function (userText) {
    var res = ah.cfg('reply_length.detail_res');
    for (var i = 0; i < res.length; i++) if (ah.re.find(res[i], 'i', userText)) return true;
    return false;
  },

  // The user's last real prompt in the transcript tail: {text, again}, again = an earlier hit of this guard (its marker inside hook
  // feedback, not in an assistant message) stands after that prompt. null when the transcript cannot be read or holds no prompt.
  owner: function (tp) {
    var types = ah.cfg('block_cap.record_types'), marker = ah.cfg('reply_length.marker');
    var lines = ah.fs.tailLines(tp, ah.cfgNum('reply_length.tail_bytes'), true, [types.claude_user, types.codex_event, '\\u', marker]);
    if (lines === null) return null;
    var flags = ah.cfg('block_cap.non_owner_flags'), origins = ah.cfg('block_cap.owner_origins');
    for (var i = lines.length - 1; i >= 0; i--) {
      var r = jx.parse(lines[i]);
      if (r.unsure) return null;
      if (r.invalid || !jx.isObj(r.v)) continue;
      var e = r.v, msg = e.message, content;
      if (e.type === types.claude_user && jx.isObj(msg)) content = msg.content;
      else if (e.type === types.codex_event && jx.isObj(e.payload) && e.payload.type === types.codex_user) {
        msg = e.payload;
        content = msg.message;
      } else continue;
      if ([e, msg].some(function (o) {
        if (flags.some(function (f) { return !!o[f]; })) return true;
        var origin = o.origin;
        return !!origin && origins.indexOf(jx.isObj(origin) ? origin.kind : origin) < 0;
      })) continue;
      var t = '';
      if (typeof content === 'string') t = content;
      else if (Array.isArray(content)) {
        if (content.some(function (b) { return b && b.type === types.tool_result; })) continue;
        t = content.filter(function (b) { return b && b.type === types.text && typeof b.text === 'string'; })
          .map(function (b) { return b.text; }).join('\n');
      }
      t = t.replace(jx.re('block_cap.leading_reminders_re', 'i'), '');
      if (!t.trim() || jx.re('block_cap.injected_re', 'i').test(t)) continue;
      return { text: t, again: rp.again(lines, i + 1, marker) };
    }
    return null;
  },

  // True when a line from `from` on is hook feedback carrying the marker (an assistant message that quotes the marker is not feedback).
  again: function (lines, from, marker) {
    var tokens = ah.cfg('reply_length.feedback_tokens'), assistant = ah.cfg('reply_length.assistant_type');
    for (var j = from; j < lines.length; j++) {
      var l = lines[j];
      if (l.indexOf(marker) < 0 || !tokens.some(function (k) { return l.indexOf(k) >= 0; })) continue;
      var r = jx.parse(l);
      if (r.unsure || r.invalid || !jx.isObj(r.v)) continue;
      if (r.v.type !== assistant) return true;
    }
    return false;
  },
  // Native Codex message records carry the role/content in payload. Other response items are not conversation messages.
  entry: function (entry) {
    if (entry && entry.type === 'response_item' && entry.payload && entry.payload.type === 'message') return entry.payload;
    if (entry && entry.type === 'event_msg' && entry.payload && entry.payload.type === 'agent_message' && typeof entry.payload.message === 'string') {
      return { type: 'assistant', role: 'assistant', content: entry.payload.message };
    }
    return entry;
  },
  // Filter with the configured Unicode word class; send only adjacent code points to the host, never whole prefixes/suffixes.
  wordBoundary: function (text, hit) {
    var before = hit[0] - 1, after = hit[1];
    // A match offset is UTF-16: retain both halves of an adjacent astral code point.
    if (before > 0 && text.charCodeAt(before) >= 0xDC00 && text.charCodeAt(before) <= 0xDFFF && text.codePointAt(before - 1) > 0xFFFF) before--;
    var end = after + (text.codePointAt(after) > 0xFFFF ? 2 : 1);
    return !ah.re.test(ah.cfg('replykit.word_before_re'), 'r', text.slice(Math.max(0, before), hit[0])) &&
      !ah.re.test(ah.cfg('replykit.word_after_re'), 'r', text.slice(after, end));
  },
  wordHits: function (src, flags, text) {
    return ah.re.findAll(src, flags, text).filter(function (hit) { return rp.wordBoundary(text, hit); });
  },
  phraseHits: function (phrase, text) {
    if (!phrase) return [];
    var src = phrase.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    return rp.wordHits(src, 'i', text);
  },
  // The last `window` bytes of a transcript as lines (`split(/\r?\n/)`, a line cut by the window dropped), or null when unreadable.
  // `needles` (optional): only the lines holding one of them come back (the host picks them; a caller that skips every other line
  // anyway never sees the rest, which is what keeps a 512 KB window out of the interpreter).
  lines: function (path, window, needles) {
    return ah.fs.tailLines(path, window, true, needles);
  },
  // The text of one transcript entry; `map` (optional) is applied to every collected string. `dedup` (Jev's input only) skips the
  // nested message when this entry's own `content` was already collected, so the text is not read twice.
  collect: function (node, map, dedup) {
    if (!node || typeof node !== 'object') return '';
    var f = map || function (s) { return s; };
    var parts = [];
    if (typeof node.text === 'string') parts.push(f(node.text));
    var content = node.content || (node.message && node.message.content);
    if (typeof content === 'string') {
      parts.push(f(content));
    } else if (Array.isArray(content)) {
      for (var i = 0; i < content.length; i++) {
        var b = content[i];
        if (!b || typeof b !== 'object') continue;
        if (typeof b.text === 'string') parts.push(f(b.text));
      }
    }
    if (node.message && typeof node.message === 'object' && node.message !== node && (!dedup || node.content)) {
      var sub = rp.collect(node.message, map, dedup);
      if (sub) parts.push(sub);
    }
    return parts.join(' ');
  },
  // The text of the last assistant entry of `lines` that has any: {text} (null when none) or {unsure: true}. `dedup`: see collect.
  lastAssistant: function (lines, map, dedup) {
    var last = null;
    for (var i = 0; i < lines.length; i++) {
      var raw = lines[i];
      // an entry whose role is `assistant` names it in the text (or spells it with an escape): the rest need no parse
      if (raw.indexOf('assistant') < 0 && raw.indexOf('agent_message') < 0 && raw.indexOf('\\u') < 0) continue;
      var t = raw.trim();
      if (!t) continue;
      var r = jx.parse(t);
      if (r.unsure) return { unsure: true };
      if (r.invalid) continue;
      var e = rp.entry(r.v);
      var role = e && (e.role || (e.message && e.message.role));
      if (role !== ah.cfg('replykit.role_assistant')) continue;
      var text = rp.collect(e, map, dedup);
      if (text) last = text;
    }
    return { text: last };
  },
};
