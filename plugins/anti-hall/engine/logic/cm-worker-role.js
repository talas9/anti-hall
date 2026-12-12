// check = "cm-worker-role" (SessionStart): a worker started by `agents spawn --code-mode` hears its instructions, again after
// every compaction; every other session hears nothing. Who is a worker is decided by the engine (ah.cmWorkerRole).
// Keys and texts: cm_workers.toml (cm.*).
'use strict';

function decide(p, opts, event) {
  if (event !== 'SessionStart') return 'allow';
  var cwd = p && typeof p.cwd === 'string' ? p.cwd : '';
  var role = cwd === '' ? null : JSON.parse(ah.cmWorkerRole(cwd));
  return role === null ? 'allow' : { advisory: text.advisoryJson(event, role) };
}
