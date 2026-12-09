// The panel <-> worker contract, declared once.
import type { Pulse, Snapshot, UpdateResult } from './types.ts'

export {}

declare module 'orca' {
  interface PluginRequests {
    /** Reads the engine (or the sample data) and answers the whole picture. `fresh` skips the
     *  worker's 10-second cache. */
    'snapshot.get': { input: { fresh?: boolean }; output: Snapshot }
    /** Sets the view (and Advanced tab) the panel opens on, for a deep link or a screenshot. UI state only. */
    'ui.show': { input: { view: 'simple' | 'advanced'; tab?: string }; output: { ok: boolean } }
    /** The status bar's light reading. */
    'pulse.get': { output: Pulse }
    /** Runs the updater's release check on a click (`--check-release`, which changes nothing) and
     *  answers what it found. The plugin runs no other updater call: the rest are commands to copy. */
    'update.check': { output: UpdateResult }
    /** Shows a worktree in Orca, as clicking it in the sidebar does. The plugin's one action in Orca. */
    'worktree.open': { input: { workspaceId: string }; output: { opened: boolean } }
  }
  interface PluginPanelEvents {
    /** Posted when the status bar reading changes, so an open panel can refresh. */
    'pulse.changed': Pulse
  }
}
