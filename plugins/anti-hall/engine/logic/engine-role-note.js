// check = "engine-role-note" (SessionStart and SubagentStart; engine-only, no Node twin). Tells the session its role, the engine
// verbs that role may run and where the full guide is (the main engine skill only). A role with a roles.describe_short entry gets one line instead (roles.msg_note_short). Each role sees only what it may use. The
// note is capped at roles.note_max characters. Texts, the matrix and the switch: roles.toml.
'use strict';

// A key added after the released pristine copy is missing when the engine answers from that fallback (an edited roles.toml that does not parse):
// the one-line note then stays off and the full note is sent, as before the switch existed.
function optCfg(key) { try { return ah.cfg(key); } catch (e) { return undefined; } }
function optSwitch(key) { try { return ah.settings.bool(key); } catch (e) { return false; } }

function decide(p, opts) {
  if (!ah.settings.bool('roles.sw_note') || ah.settings.skipped(ah.cfg('roles.guard_name'))) return 'allow';
  var host = (opts && opts.host === 'codex') || coordinator.payloadIsCodex(p) ? 'codex' : 'claude';
  var role = roles.detect(p, host);
  var verbs = roles.verbsFor(role), max = ah.cfg('roles.note_max');
  var skill = ah.cfg('roles.skill_host')[host].ref.replace('{skill}', ah.cfg('roles.main_skill').name);
  var what = ah.cfg('roles.describe')[role];
  var event = p && typeof p.hook_event_name === 'string' && p.hook_event_name !== '' ? p.hook_event_name : 'SessionStart';
  // The one-line note is an extra DEFAULT for an unedited note: it replaces the full note only while EVERY text and limit the full note reads
  // (msg_note, msg_note_more, msg_none, note_max, the skill reference, this role's roles.describe entry) still holds its stock value. An edit of any
  // one of them keeps the full, edited note, switch on or off.
  var shortMsg = optSwitch('roles.sw_note_short') ? optCfg('roles.msg_note_short') : undefined;
  var shortWhat = typeof shortMsg === 'string' ? optCfg('roles.describe_short') : undefined;
  var brief = shortWhat && typeof shortWhat === 'object' ? shortWhat[role] : undefined;
  if (typeof brief === 'string' && brief !== '') {
    var stock = optCfg('roles.stock_texts'), stockWhat = optCfg('roles.stock_describe');
    var unedited = !!stock && typeof stock === 'object' && !!stockWhat && typeof stockWhat === 'object' && what === stockWhat[role]
      && stock.skill && skill === stock.skill[host] && max === stock.note_max
      && ['msg_note', 'msg_note_more', 'msg_none'].every(function (k) { return typeof stock[k] === 'string' && ah.cfg('roles.' + k) === stock[k]; });
    var line = unedited ? text.render(shortMsg, { role: role, what: brief, skill: skill }) : '';
    if (unedited && line.length <= max) {
      var evShort = optCfg('roles.event_emitted_short');
      if (typeof evShort === 'string') ah.metric('role_note_emitted', ['form', evShort]);
      return { advisory: text.advisoryJson(event, line) };
    }
  }
  // Verbs the guard refuses here without the owner's request (a harness that locks owner verbs against agents) are listed apart, asked of
  // the guard's own judgement, so the note never offers what the next call refuses.
  var lockText = optCfg('roles.msg_note_locked'), h = spawn.harness(), locked = [];
  if (typeof lockText === 'string' && h !== null && h.ownerAgentLock === true) {
    var refusal = ah.cfg('mesh_write.roles_msg_agent_owner_lock');
    locked = verbs.filter(function (v) { return roles.judgeRole(role, v, []).why === text.render(refusal, { verb: v }); });
    verbs = verbs.filter(function (v) { return locked.indexOf(v) < 0; }).concat(locked);
  }
  var shown = verbs.slice(), free = verbs.length - locked.length;
  function list() {
    var open = shown.slice(0, free), owner = shown.slice(free);
    var head = open.length > 0 ? open.join(', ') : ah.cfg('roles.msg_none');
    return owner.length > 0 ? head + text.render(lockText, { verbs: owner.join(', ') }) : head;
  }
  function build() {
    var more = shown.length < verbs.length ? text.render(ah.cfg('roles.msg_note_more'), { n: verbs.length - shown.length }) : '';
    return text.render(ah.cfg('roles.msg_note'), {
      role: role, what: what, verbs: list(), more: more, skill: skill,
    });
  }
  var t = build();
  while (t.length > max && shown.length > 0) { shown.pop(); t = build(); }
  var evFull = optCfg('roles.event_emitted_full');
  if (typeof evFull === 'string') ah.metric('role_note_emitted', ['form', evFull]);
  return { advisory: text.advisoryJson(event, t) };
}
