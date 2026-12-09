/** Settings defaults the worker and the manifest share. The manifest (`orca-plugin.json`) holds the
 *  same numbers; a test keeps the two equal. */

/** A mailbox whose last message is older than this many days is folded into "Ended or stale agents". */
export const DEFAULT_MESH_STALE_DAYS = 14

/** The longest one snapshot may spend on engine calls; calls left when it runs out are skipped and
 *  reported as timed out. Below the panel's own 90 s request limit (panel/main.js), so the panel
 *  always gets an answer. */
export const SNAPSHOT_BUDGET_MS = 60_000

/** The same limit for one status bar reading. */
export const PULSE_BUDGET_MS = 20_000
