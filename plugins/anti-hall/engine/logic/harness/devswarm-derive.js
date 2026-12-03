// Derive script of the DevSwarm harness (T-119 #1106 L2b-2): what the app-database builder row says that no single column does.
// Input {record, row, words}: `row` holds only the columns the database HAS (a missing column is absent, a NULL cell is null).
// Output: the uniform fields to set. Pure: no host call, no exec. The rules are the ones the app-database snapshot applies
// today (dssup/appsync/snap.rs): isActive = 1 is open; isActive = 0 is archived when the isHidden column is absent or 1;
// anything else is idle. A builderType that is null or empty names no role: is_primary is null (unknown), which the engine reads as a Primary.
'use strict';

function deriveRecord(input) {
  var row = input.row || {};
  var num = function (v) { return v === null || v === undefined ? 0 : Number(v); };
  var active = num(row.isActive);
  var hasHidden = Object.prototype.hasOwnProperty.call(row, 'isHidden');
  var lifecycle = active === 1 ? 'active' : (active === 0 && (!hasHidden || num(row.isHidden) === 1) ? 'archived' : 'idle');
  var type = row.builderType;
  var known = typeof type === 'string' && type !== '';
  return { lifecycle: lifecycle, is_primary: known ? type === ah.cfg('mesh_write.builder_type_primary') : null };
}
