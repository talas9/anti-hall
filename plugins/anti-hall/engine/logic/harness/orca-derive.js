// Derive script of the Orca harness (T-119 #1106 L2b-2): what a `worktree list --json` row says that no single field does.
// Input {record, row, words}; output: the uniform fields to set. Pure: no host call, no exec. Words come from orca.toml
// [record_words]: `archived_status` (a workspaceStatus that means archived: Orca keeps isArchived false for it) and `branch_prefix`.
// Role (tri-state, positive evidence only): a parent (parentWorktreeId, or the parent in its lineage) means child (is_primary false);
// isMainWorktree true with no parent means Primary (true); anything else is unresolved (null), which the engine never reads as a Primary.
// is_primary is a protected-workspace flag, not a role or privilege proof, until #1141. The listing's child test also reads the lineage
// parent; orca.toml [role] child_when_any (a caller check) cannot: its lookup is one host field per condition, and a null `lineage`
// object makes a nested path unanswerable, which would leave every Primary caller role-unresolved.
'use strict';

function deriveRecord(input) {
  var row = input.row || {}, words = input.words || {};
  var archived = row.isArchived === true || (words.archived_status !== undefined && row.workspaceStatus === words.archived_status);
  var lineage = row.lineage && typeof row.lineage === 'object' ? row.lineage : null;
  var parent = row.parentWorktreeId || (lineage && lineage.parentWorktreeId) || null;
  var primary = parent ? false : (row.isMainWorktree === true ? true : null);
  var out = { lifecycle: archived ? 'archived' : 'active', is_primary: primary, parent: parent };
  var prefix = words.branch_prefix;
  if (typeof row.branch === 'string' && prefix && row.branch.indexOf(prefix) === 0) out.branch = row.branch.slice(prefix.length);
  return out;
}
