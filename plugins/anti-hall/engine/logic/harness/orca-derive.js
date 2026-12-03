// Derive script of the Orca harness (T-119 #1106 L2b-2): what a `worktree list --json` row says that no single field does.
// Input {record, row, words}; output: the uniform fields to set. Pure: no host call, no exec. Words come from orca.toml
// [record_words]: `archived_status` (a workspaceStatus that means archived: Orca keeps isArchived false for it) and `branch_prefix`.
// A worktree with a parent (parentWorktreeId, or the parent in its lineage) is a child; one with neither field in the row names no role
// (is_primary null: the engine reads it as a Primary).
'use strict';

function deriveRecord(input) {
  var row = input.row || {}, words = input.words || {};
  var archived = row.isArchived === true || (words.archived_status !== undefined && row.workspaceStatus === words.archived_status);
  var lineage = row.lineage && typeof row.lineage === 'object' ? row.lineage : null;
  var parent = row.parentWorktreeId || (lineage && lineage.parentWorktreeId) || null;
  var sawRole = Object.prototype.hasOwnProperty.call(row, 'parentWorktreeId') || lineage !== null || typeof row.isMainWorktree === 'boolean';
  var out = { lifecycle: archived ? 'archived' : 'active', is_primary: sawRole ? (row.isMainWorktree === true || !parent) : null, parent: parent };
  var prefix = words.branch_prefix;
  if (typeof row.branch === 'string' && prefix && row.branch.indexOf(prefix) === 0) out.branch = row.branch.slice(prefix.length);
  return out;
}
