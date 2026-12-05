// Derive script of the Orca harness (T-119 #1106 L2b-2): what a `worktree list --json` row says that no single field does.
// Input {record, row, words}; output: the uniform fields to set. Pure: no host call, no exec. Words come from orca.toml
// [record_words]: `archived_status` (a workspaceStatus that means archived: Orca keeps isArchived false for it) and `branch_prefix`.
// Only the configured boolean distinguishes the protected main checkout from a child. Missing or malformed evidence stays unresolved.
'use strict';

function deriveRecord(input) {
  var row = input.row || {}, words = input.words || {};
  var archived = row.isArchived === true || (words.archived_status !== undefined && row.workspaceStatus === words.archived_status);
  var lineage = row.lineage && typeof row.lineage === 'object' ? row.lineage : null;
  var parent = row.parentWorktreeId || (lineage && lineage.parentWorktreeId) || null;
  var primary = typeof row[words.main_worktree] === 'boolean' ? row[words.main_worktree] : null;
  var out = { lifecycle: archived ? 'archived' : 'active', is_primary: primary, parent: parent };
  var prefix = words.branch_prefix;
  if (typeof row.branch === 'string' && prefix && row.branch.indexOf(prefix) === 0) out.branch = row.branch.slice(prefix.length);
  return out;
}
