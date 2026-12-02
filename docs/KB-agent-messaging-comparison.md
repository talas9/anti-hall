# Agent messaging: anti-hall mesh vs DevSwarm vs Orca

> Compiled 2026-12-02 from each tool's CLI help and anti-hall's shipped config (harness/devswarm.toml, harness/orca.toml, defaults/mesh_*.toml); one Orca wait test was run live. '?' = not verified yet. Re-verify after a DevSwarm or Orca upgrade.

| Feature | anti-hall mesh | DevSwarm native | Orca |
|---|---|---|---|
| Delivery receipt | per-recipient ok/seq; read receipts | manual acknowledge / accept / complete / fail | send returns a receipt; a held delivery is flagged |
| Read/unread state | cursors, unread counts | pending count only | check --unread / --peek / --all |
| Two-step consume/ack | default (read, then ack) | read-messages is non-consuming | plain `check` consumes; --peek is non-consuming |
| Blocking wait | no --wait flag (?); wake cron/watcher | monitor polls and exits | check --wait; ask --wait up to 30 min |
| Wake the addressee | push, addressed audience only | tasks only (plain messages ?) | push worker<->coordinator; --interrupt |
| Reply / threads | --reply-to | none | reply, --thread-id, ask --resume |
| Subject / message types | urgency + question; no subject | informational / task | subject required; 9 types; priority |
| Broadcast / groups | broadcast, rooms, multi-recipient | single target only | @all / @idle / @worktree, own run only |
| Durable history | local SQLite with a delivery WAL; no automatic deletion | ? | terminal mailbox lost when the terminal closes (chat/run mail ?) |
| Idempotent retry | hash dedupe | --operation-id | --retry-request (harness: unverified) |
| Sender identity | roster + ranks; agents cannot claim the owner identity | ? | --from accepted; no verification found |
| Permission rules | ranks; only privileged ranks wake everyone | accept by exact recipient only | per-type rules (e.g. worker_done to its dispatch only) |
| Cross-machine | no (local only) | ? | yes (--on <server>, pairing) |
| Task / dispatch layer | gate / done / plan | accept -> complete/fail | task-create, dispatch, gates, deny |

## What this means for the harness adapter

- Under Orca, delivery, ack, wait, reply and wake come from Orca itself through the harness msg.* ops; the mesh does not re-implement them there.
- The mesh stays the layer for what Orca lacks: verified sender identity and ranks, durable history, rooms, and two-step consume/ack.
- Open checks (live): whether Orca verifies --from, chat/run mail retention, size limits.
