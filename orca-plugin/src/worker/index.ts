// The plugin's worker: it reads anti-hall (see engine.ts for exactly what it runs), answers the
// panel and keeps the status bar item current. It is read-only: it changes no anti-hall setting or
// state and decides nothing in Orca (no hooks, no terminal text, nothing sent to an agent). Its one
// Orca action is opening a worktree the person clicks, as the sidebar does.
import { readFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import type { OrcaWorkerApi } from 'orca/worker'
import '../shared/protocol.ts'
import type { Pulse, ScopeProject, ScopeWorkspace, Snapshot } from '../shared/types.ts'
import { demoPulse, demoSnapshot } from './demo.ts'
import { antiHallHome, engineExists, engineHome, makeRunner, resolveEnginePath, withDeadline, type Runner } from './engine.ts'
import { DEFAULT_MESH_STALE_DAYS, PULSE_BUDGET_MS, SNAPSHOT_BUDGET_MS } from '../shared/defaults.ts'
import { openOwnPanel } from './open-panel.ts'
import { buildPulse, buildSnapshot, type DoneWorktree } from './snapshot.ts'

/** Storage keys the panel writes (UI state only). */
export const READ_IDS_KEY = 'readIds'
export const FOCUS_KEY = 'focus'

type Settings = {
  enginePath: string
  projectFolder: string
  pollSeconds: number
  holdWindowMinutes: number
  meshStaleDays: number
  stuckMinutes: number
  statusBar: boolean
  demo: boolean
  orcaCliPath: string
}

const SNAPSHOT_CACHE_MS = 10_000
/** A workspace id as Orca gives it (`<repo id>::<path>`): a non-empty string with no control characters. */
const WORKSPACE_ID = /^[^\u0000-\u001f\u007f]{1,4096}$/
/** A snapshot this recent still counts its stuck agents in the status bar. */
const STUCK_CACHE_MS = 10 * 60_000
const EVENT_DEBOUNCE_MS = 3_000

type WorkspaceRow = { id: string; kind: string; name: string; project?: string | null; projectId?: string | null; path: string; branch: string | null; hostId: string | null; status?: { state: string } }

export type WorkerDeps = { makeRun?: (enginePath: string) => Runner; now?: () => number }

let active: { dispose(): void } | null = null

/** Orca awaits this before it stops the worker: clears the poll and debounce timers. */
export function deactivate(): void {
  active?.dispose()
  active = null
}

export default function activate(orca: OrcaWorkerApi, deps: WorkerDeps = {}): { dispose(): void } {
  active?.dispose()
  const now = deps.now ?? Date.now
  let settings: Settings = { enginePath: '', projectFolder: '', pollSeconds: 60, holdWindowMinutes: 60, meshStaleDays: DEFAULT_MESH_STALE_DAYS, stuckMinutes: 20, statusBar: true, demo: false, orcaCliPath: '' }
  let run: Runner = (deps.makeRun ?? ((p) => makeRunner({ enginePath: p })))(resolveEnginePath(''))
  let cached: { at: number; snapshot: Snapshot } | null = null
  let lastPulse: Pulse | null = null
  let timer: ReturnType<typeof setInterval> | null = null
  let debounce: ReturnType<typeof setTimeout> | null = null
  let disposed = false

  const enginePath = () => resolveEnginePath(settings.enginePath)

  async function loadSettings(): Promise<void> {
    try {
      const all = (await orca.settings.get()) as Record<string, unknown>
      settings = {
        enginePath: typeof all.enginePath === 'string' ? all.enginePath : '',
        projectFolder: typeof all.projectFolder === 'string' ? all.projectFolder : '',
        pollSeconds: clamp(all.pollSeconds, 15, 900, 60),
        holdWindowMinutes: clamp(all.holdWindowMinutes, 5, 1440, 60),
        meshStaleDays: clamp(all.meshStaleDays, 1, 365, DEFAULT_MESH_STALE_DAYS),
        stuckMinutes: clamp(all.stuckMinutes, 1, 1440, 20),
        statusBar: all.statusBar !== false,
        demo: all.demo === true,
        orcaCliPath: typeof all.orcaCliPath === 'string' ? all.orcaCliPath : ''
      }
    } catch {
      // keep the defaults
    }
    run = (deps.makeRun ?? ((p) => makeRunner({ enginePath: p })))(enginePath())
    cached = null
  }

  async function workspaces(): Promise<WorkspaceRow[]> {
    try {
      const answer = (await orca.host.call('workspace.list', { includeStatus: true })) as { workspaces?: WorkspaceRow[] }
      return Array.isArray(answer?.workspaces) ? answer.workspaces : []
    } catch {
      return []
    }
  }

  /** Orca's projects with the folders and names that tie anti-hall agents, defects and blocks to
   *  them, and each workspace's project, so the panel can follow the focused workspace. */
  async function scopeData(rows: WorkspaceRow[]): Promise<{ projects: ScopeProject[]; workspaces: ScopeWorkspace[] }> {
    const byId = new Map<string, ScopeProject>()
    const keyOf = (w: WorkspaceRow) => String(w.projectId ?? w.project ?? w.path)
    for (const w of rows) {
      const id = keyOf(w)
      const p = byId.get(id) ?? { id, name: String(w.project ?? w.name), paths: [], names: [] }
      if (w.path && !p.paths.includes(w.path)) p.paths.push(w.path)
      for (const n of [w.name, w.project, w.path.split('/').pop()]) if (n && !p.names.includes(n)) p.names.push(n)
      byId.set(id, p)
    }
    try {
      const answer = (await orca.host.call('project.list', {})) as { projects?: { id: string; name: string; path: string }[] }
      for (const pr of answer?.projects ?? []) {
        const p = byId.get(pr.id)
        if (!p) continue
        if (pr.path && !p.paths.includes(pr.path)) p.paths.push(pr.path)
        if (pr.name && !p.names.includes(pr.name)) p.names.push(pr.name)
        p.name = pr.name || p.name
      }
    } catch {
      // project.list is newer than the host floor: workspace paths alone still scope
    }
    return { projects: [...byId.values()], workspaces: rows.map((w) => ({ id: w.id, name: w.name, branch: w.branch, projectId: keyOf(w) })) }
  }

  function doneWorktrees(rows: WorkspaceRow[]): DoneWorktree[] {
    return rows.filter((w) => w.kind === 'worktree' && w.status?.state === 'done').map((w) => ({ id: w.id, name: w.name, branch: w.branch }))
  }

  /** Project checkouts for the mesh: the setting, else the focused workspace's, then other local ones (one per project). */
  async function meshFolders(rows: WorkspaceRow[]): Promise<string[]> {
    if (settings.projectFolder.trim()) return [settings.projectFolder.trim()]
    let focused: string | null = null
    try {
      const context = (await orca.host.call('workspace.readContext', {})) as { workspaceId?: string } | null
      focused = rows.find((w) => w.id === context?.workspaceId)?.path ?? null
    } catch {
      focused = null
    }
    const seen = new Set<string>()
    const out: string[] = []
    const local = rows.filter((w) => (w.hostId === 'local' || w.hostId === null) && w.path)
    for (const w of [...(focused ? local.filter((x) => x.path === focused) : []), ...local]) {
      const project = w.project ?? w.projectId ?? w.path
      if (seen.has(String(project))) continue
      seen.add(String(project))
      out.push(w.path)
    }
    return out
  }

  async function readIds(): Promise<Set<string>> {
    try {
      const value = await orca.storage.get(READ_IDS_KEY)
      return new Set(Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : [])
    } catch {
      return new Set()
    }
  }

  /** One snapshot at a time: a request while one is being built shares it. */
  let building: Promise<Snapshot> | null = null

  function snapshot(fresh: boolean): Promise<Snapshot> {
    if (settings.demo) return Promise.resolve(demoSnapshot(now()))
    if (!fresh && cached && now() - cached.at < SNAPSHOT_CACHE_MS) return Promise.resolve(cached.snapshot)
    if (!building) building = buildOne().finally(() => (building = null))
    return building
  }

  async function buildOne(): Promise<Snapshot> {
    const path = enginePath()
    const rows = await workspaces()
    const scope = await scopeData(rows)
    const result = await buildSnapshot({
      run: withDeadline(run, Date.now() + SNAPSHOT_BUDGET_MS),
      enginePath: path,
      engineHome: engineHome(path),
      antiHallHome: antiHallHome(path),
      exists: await engineExists(path),
      now: now(),
      holdWindowMin: settings.holdWindowMinutes,
      meshStaleDays: settings.meshStaleDays,
      meshFolders: await meshFolders(rows),
      doneWorktrees: doneWorktrees(rows),
      stuckAfterS: settings.stuckMinutes * 60,
      installedPluginsFile: join(homedir(), '.claude', 'plugins', 'installed_plugins.json'),
      projects: scope.projects,
      workspaces: scope.workspaces,
      titles: rows.map((w) => ({ path: w.path, name: w.name }))
    })
    result.versions.plugin = pluginVersion()
    cached = { at: now(), snapshot: result }
    return result
  }

  function stuckFromCache(): number {
    if (!cached || now() - cached.at > STUCK_CACHE_MS) return 0
    return (cached.snapshot.cards ?? []).filter((c) => c.card === 'stuck').length
  }

  async function pulse(): Promise<Pulse> {
    if (settings.demo) return demoPulse()
    const path = enginePath()
    const rows = await workspaces()
    const p = await buildPulse({
      run: withDeadline(run, Date.now() + PULSE_BUDGET_MS),
      exists: await engineExists(path),
      engineHome: engineHome(path),
      antiHallHome: antiHallHome(path),
      now: now(),
      holdWindowMin: settings.holdWindowMinutes,
      meshFolders: await meshFolders(rows),
      readIds: await readIds()
    })
    // "Needs you" also lists agents that went quiet with open work. The agent list is a heavy read,
    // so the status bar counts them from the last snapshot while it is recent, never a new query.
    return { ...p, needsYou: p.needsYou + stuckFromCache() }
  }

  /** Set while a status bar refresh runs: a tick or event that lands meanwhile is dropped, so a
   *  slow engine never stacks refreshes. */
  let pulsing = false

  async function refreshPulse(): Promise<void> {
    if (disposed || pulsing) return
    pulsing = true
    let next: Pulse
    try {
      next = await pulse()
    } catch (error) {
      orca.log(`pulse failed: ${(error as Error).message}`)
      return
    } finally {
      pulsing = false
    }
    try {
      await orca.host.call('statusBar.update', { id: 'health', ...statusBarItem(next, settings.statusBar) })
    } catch {
      // statusBar.update is desktop-only; elsewhere there is no item to change
    }
    if (JSON.stringify(next) !== JSON.stringify(lastPulse)) {
      lastPulse = next
      orca.panels.post('pulse.changed', next)
    }
  }

  function schedule(): void {
    if (timer) clearInterval(timer)
    if (disposed) return
    timer = setInterval(() => void refreshPulse(), settings.pollSeconds * 1000)
  }

  // Settings load once before any answer, so nothing reads the engine with default paths first.
  const ready = loadSettings()

  orca.panels.handle('snapshot.get', async (input) => {
    await ready
    return snapshot(input?.fresh === true)
  })
  // Deep link: which view and Advanced tab the panel opens on. Only UI state, only known names.
  orca.panels.handle('ui.show', async (input) => {
    const view = input?.view === 'advanced' ? 'advanced' : 'simple'
    const tab = typeof input?.tab === 'string' && /^[a-z]{3,12}$/.test(input.tab) ? input.tab : null
    try {
      await orca.storage.set('view', view)
      if (tab) await orca.storage.set('tab', tab)
    } catch {
      return { ok: false }
    }
    return { ok: true }
  })
  orca.panels.handle('pulse.get', async () => {
    await ready
    return lastPulse ?? (await pulse())
  })
  // The one Orca action: open the worktree the person clicked, as the sidebar does.
  orca.panels.handle('worktree.open', async (input) => {
    await ready
    const id = (input as { workspaceId?: unknown } | undefined)?.workspaceId
    if (typeof id !== 'string' || !WORKSPACE_ID.test(id)) return { opened: false }
    await orca.host.call('workspace.open', { workspaceId: id })
    return { opened: true }
  })

  orca.commands.register('anti-hall.show', async () => {
    await ready
    try {
      await orca.storage.set(FOCUS_KEY, 'inbox')
    } catch {
      // the panel opens on its last view
    }
    return await openOwnPanel(settings.orcaCliPath)
  })
  orca.commands.register('anti-hall.demo', async () => {
    await orca.settings.set('demo', !settings.demo)
    return settings.demo ? 'Sample data off' : 'Sample data on'
  })

  orca.events.on('agent.status.changed', () => {
    if (debounce) clearTimeout(debounce)
    debounce = setTimeout(() => void refreshPulse(), EVENT_DEBOUNCE_MS)
  })
  orca.settings.onDidChange(() => {
    void loadSettings().then(() => {
      schedule()
      return refreshPulse()
    })
  })
  orca.storage.onDidChange(({ key }) => {
    if (key === READ_IDS_KEY) void refreshPulse()
  })

  void ready.then(() => {
    schedule()
    return refreshPulse()
  })

  active = {
    dispose() {
      disposed = true
      if (timer) clearInterval(timer)
      if (debounce) clearTimeout(debounce)
      timer = null
      debounce = null
    }
  }
  return active
}

export function statusBarItem(p: Pulse, visible: boolean): { text: string; tone: 'success' | 'warning' | 'danger'; tooltip: string; visible: boolean } {
  if (p.health === 'missing') return { text: 'ah ✗ not installed', tone: 'danger', tooltip: 'anti-hall is not installed. Click for details.', visible }
  const up = p.health === 'ok'
  // Calm is "ah ✓"; a count appears only for items that wait on the owner personally.
  const text = !up ? 'ah ✗' : p.needsYou > 0 ? `ah ✓ · ${p.needsYou} need you` : 'ah ✓'
  const tone = !up ? 'danger' : p.needsYou > 0 ? 'warning' : 'success'
  const held = p.held > 0 ? ` ${p.held} held in the last window.` : ''
  const tooltip = `anti-hall ${up ? 'is running' : 'is not running'}${p.version ? ` (engine ${p.version.split('+')[0]})` : ''}.${held} Click to open the panel.`
  return { text, tone, tooltip, visible }
}

/** This plugin's own version, from its manifest next to the worker. Null when it cannot be read. */
function pluginVersion(): string | null {
  try {
    const here = dirname(fileURLToPath(import.meta.url))
    const manifest = JSON.parse(readFileSync(join(here, '..', '..', 'orca-plugin.json'), 'utf8')) as { version?: unknown }
    return typeof manifest.version === 'string' ? manifest.version : null
  } catch {
    return null
  }
}

function clamp(v: unknown, min: number, max: number, fallback: number): number {
  return typeof v === 'number' && Number.isFinite(v) ? Math.min(max, Math.max(min, Math.round(v))) : fallback
}
