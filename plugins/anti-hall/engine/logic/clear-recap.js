// check = "clear-recap" (UserPromptSubmit, Claude and Codex): the engine's own trigger prompt after it cleared a chat. It is answered with a
// block whose reason is the recap the auto_rotate job wrote (the last answers, each with its question), so the owner reads them as a
// notice and no model turn runs. Only the exact prompt (clear_recap.trigger_re) of this very chat with the recap's nonce is answered;
// anything else passes untouched. A block here runs no other check of this event (dispatch.exclusive_checks). Keys and texts:
// clear_recap.toml (clear_recap.*).
'use strict';

function decide(p) {
  var prompt = p && typeof p.prompt === 'string' ? p.prompt.trim() : '';
  if (!prompt) return 'allow';
  var m = new RegExp(ah.cfg('clear_recap.trigger_re')).exec(prompt);
  if (!m || !ah.settings.bool('clear_recap.set_enabled') || cb.ownChat(p) !== m[1]) return 'allow';
  var recap = cb.readObj(cb.rotFile('clear_recap.file_prefix', m[1]));
  if (!recap || recap.nonce !== m[2] || typeof recap.text !== 'string' || !recap.text) return 'allow';
  var shown = cb.rotFile('clear_recap.shown_prefix', m[1]), was = cb.readObj(shown);
  var reason = was && was.nonce === m[2] ? ah.cfg('clear_recap.already_shown') : recap.text;
  // the job reads this receipt: without it the recap travels with the resume prompt. It lands only once the answer was delivered, so an
  // answer nobody received is not counted as shown
  var home = ah.home();
  if (home) ah.state.op(home, 'after_reply', shown, JSON.stringify({ nonce: m[2], shownAt: ah.clock.now() }));
  ah.metric(ah.cfg('clear_recap.metric'), ['outcome', 'shown']);
  var out = { decision: 'block', reason: reason };
  // Claude Code would add "Original prompt: <the trigger>" below the text; Codex does not know the field
  if (!cb.codexPayload(p)) out.hookSpecificOutput = { hookEventName: 'UserPromptSubmit', suppressOriginalPrompt: true };
  return { exact: { code: 0, out: JSON.stringify(out) + '\n', err: '' } };
}
