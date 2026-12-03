// Derive script of the DevSwarm harness (T-119 #1106 L2b-2): what the app-database builder row says that no single column does.
// Input {record, row, words}: `row` holds only the columns the database HAS (a missing column is absent, a NULL cell is null).
// The column names come from devswarm_sup.as_c_* (the same keys the app-database snapshot reads). Output: the uniform fields to set. Pure: no host call, no exec. The rules are the ones the app-database snapshot applies
// today (dssup/appsync/snap.rs): isActive = 1 is open; isActive = 0 is archived when the isHidden column is absent or 1;
// anything else is idle. builderType is trimmed and lowercased (as dswire/live.rs does); one that is null or empty names no role: is_primary is null (unresolved), which the engine never reads as a Primary.
'use strict';

function deriveRecord(input) {
  var row = input.row || {};
  var num = function (v) { return v === null || v === undefined ? 0 : Number(v); };
  var colActive = ah.cfg('devswarm_sup.as_c_is_active'), colHidden = ah.cfg('devswarm_sup.as_c_is_hidden'), colType = ah.cfg('devswarm_sup.as_c_builder_type');
  var active = num(row[colActive]);
  var hasHidden = Object.prototype.hasOwnProperty.call(row, colHidden);
  var lifecycle = active === 1 ? 'active' : (active === 0 && (!hasHidden || num(row[colHidden]) === 1) ? 'archived' : 'idle');
  var type = typeof row[colType] === 'string' ? row[colType].trim().toLowerCase() : '';
  var known = type !== '';
  return { lifecycle: lifecycle, is_primary: known ? type === ah.cfg('mesh_write.builder_type_primary') : null };
}
