// Builds the whole picture from the engine's read verbs and the few files no verb exposes.
// Every source is read on its own: one that fails leaves its part empty and is listed in
// `sources` with why, so the panel can say "not available" instead of guessing.
import { join } from 'node:path'
import { DEFAULT_MESH_STALE_DAYS } from '../shared/defaults.ts'
import type { Insight, MailItem, AgentCard, Block, Defect, Dogfood, Engine, Grant, Heartbeat, Hold, InboxItem, LogLine, MeshBox, MeshProject, Plan, Pulse, QuickSetting, Refusal, ScopeProject, ScopeWorkspace, Setting, TaskWindow, UpdateCheck, Snapshot, SourceReport, Diagnostics } from '../shared/types.ts'
import type { ReadVerb, RunResult, Runner } from './engine.ts'
import { createdAt, engineDefaultText, taskStore, DEFECT_FILE_CAP, defectFiles, heartbeat, pluginRoot, readSmall, readTail, settingsRegistryText, taskSnapshots } from './files.ts'
import { type LiveSession, memoryFreePct, homeDisk, parseChecks, parseGhState, parseProcwatch, readGhState, readSessions } from './insight.ts'
import {
  baseName,
  buildInbox,
  engineHealth,
  hourStrip,
  healthHeadline,
  healthTone,
  blocksHasMore,
  cleanVersion,
  DEFAULT_STUCK_AFTER_S,
  inboxCapped,
  ownerActionable,
  parseAfk,
  parseAgents,
  parseBlocks,
  parseInstalledClient,
  parseUpdate,
  parseDefects,
  parseDogfood,
  parseGrants,
  parseHeartbeats,
  parseHolds,
  parseLogErrors,
  parseMail,
  parseMeshUnread,
  parseMeshRoster,
  emptyRoster,
  classifyMeshBoxes,
  splitOwnerMail,
  parseOutcomes,
  parseTaskStore,
  parseAgentBudget,
  emptyAh,
  parseRefusals,
  mergeSettings,
  parseSettingsRegistry,
  parseUserSettings,
  parseStatus,
  parseTaskSnapshot,
  parseVersion,
  snapshotSession,
  startOfDay,
  type StatusFacts
} from './parse.ts'

/** The switches the Simple view offers, in order. */
export const QUICK_SETTINGS: readonly { key: string; label: string }[] = [
  { key: 'autoHandover.enabled', label: 'Auto-handover' },
  { key: 'autoHandover.pct', label: 'Auto-handover at %' },
  { key: 'nudges.enabled', label: 'Nudges' },
  { key: 'jev.enabled', label: 'Jev' }
]

/** A heartbeat older than this means the daemon stopped writing it. */
const HEARTBEAT_STALE_S = 120
/** Mailboxes of at most this many projects are read per snapshot. */
const MAX_MESH_PROJECTS = 3
/** Dogfood reports newer than this count as new. */
const DOGFOOD_NEW_MS = 7 * 24 * 3_600_000
/** The engine-log tail the panel reads. */
const LOG_TAIL_BYTES = 768 * 1024
/** The owner's mailbox id in the mesh (`mesh send --to admin`; `mesh unread` lists it as `admin`). */
const OWNER_BOX = 'admin'
/** How many dogfood reports and owner-force grants the snapshot carries; more are "N+". */
const DOGFOOD_SHOWN = 100
const GRANTS_SHOWN = 50

export type DoneWorktree = { id: string; name: string; branch: string | null }

export type SnapshotDeps = {
  run: Runner
  enginePath: string
  engineHome: string
  antiHallHome: string
  exists: boolean
  now: number
  holdWindowMin: number
  /** Project checkouts whose mesh mailbox to read, most relevant first. */
  meshFolders: string[]
  /** Mailboxes whose last message is older than this many days fold away (setting `meshStaleDays`). */
  meshStaleDays?: number
  doneWorktrees: DoneWorktree[]
  /** Seconds of silence after which a Primary with open work counts as stuck (`stuckMinutes` setting). */
  stuckAfterS?: number
  /** Claude's `installed_plugins.json`, for the client version when the engine does not report it. */
  installedPluginsFile?: string
  /** Orca's projects and workspaces, for scoping the panel to the focused project. */
  projects?: ScopeProject[]
  workspaces?: ScopeWorkspace[]
  /** The cached `update --check-release` result, from plugin storage. */
  updateCheck?: UpdateCheck | null
  /** Orca's display title for each workspace folder, to name agents by it instead of their slug. */
  titles?: { path: string; name: string }[]
}

async function timed(sources: SourceReport[], name: string, run: () => Promise<RunResult>): Promise<unknown | null> {
  const result = await run()
  sources.push(result.ok ? { name, state: 'ok', ms: result.ms } : { name, state: result.state, message: result.message, ms: result.ms })
  return result.ok ? result.json : null
}

/** Runs one parse step; a throw (an engine shape this reader does not know) leaves that part at
 *  its fallback and is listed in `sources` as an error, so one bad source never blanks the panel. */
export function guarded<T>(sources: SourceReport[], name: string, fallback: T, fn: () => T): T {
  try {
    return fn()
  } catch (error) {
    sources.push({ name, state: 'error', message: `could not read: ${String((error as Error)?.message ?? error).slice(0, 200)}`, ms: 0 })
    return fallback
  }
}

export async function guardedAsync<T>(sources: SourceReport[], name: string, fallback: T, fn: () => Promise<T>): Promise<T> {
  try {
    return await fn()
  } catch (error) {
    sources.push({ name, state: 'error', message: `could not read: ${String((error as Error)?.message ?? error).slice(0, 200)}`, ms: 0 })
    return fallback
  }
}

const read = (deps: SnapshotDeps, verb: ReadVerb, cwd?: string) => () => deps.run({ kind: 'read', verb }, cwd ? { cwd } : undefined)

/** Every setting with its value, from the engine's registry and the person's settings file. */
export async function readSettings(engineHome: string, antiHallHome: string): Promise<{ settings: Setting[]; registryFound: boolean }> {
  const registryText = await settingsRegistryText(await pluginRoot(engineHome))
  const userText = await readSmall(join(antiHallHome, 'settings.json'), 1024 * 1024)
  return { settings: mergeSettings(registryText ? parseSettingsRegistry(registryText) : [], parseUserSettings(userText)), registryFound: registryText !== null }
}

/** The owner-mailbox messages of one project checkout, read without moving any cursor. Nothing is
 *  read when the box holds nothing unread. */
export async function readMailbox(run: Runner, folder: string, unread: number, names: ReadonlyMap<string, string>): Promise<{ mail: MailItem[]; error: string | null }> {
  if (unread <= 0) return { mail: [], error: null }
  const result = await run({ kind: 'mailRead' }, { cwd: folder })
  return result.ok ? { mail: parseMail(result.json, unread, folder, names), error: null } : { mail: [], error: result.message }
}

/** The title Orca shows for the workspace that holds `path` (the folder itself or one inside it). */
export function titleFor(path: string, titles: readonly { path: string; name: string }[]): string | null {
  if (!path) return null
  let best: { path: string; name: string } | null = null
  for (const t of titles) if ((path === t.path || path.startsWith(t.path.endsWith('/') ? t.path : t.path + '/')) && (!best || t.path.length > best.path.length)) best = t
  return best?.name ?? null
}

export function emptyDiagnostics(): Diagnostics {
  return { cpuPct: null, cpuBudgetPct: null, memMb: null, memBudgetMb: null, hookP50Ms: null, hookP95Ms: null, requests: null, blocksTotal: null, advisoriesTotal: null, errors: [] }
}

export function missingSnapshot(now: number, holdWindowMin: number): Snapshot {
  return {
    mode: 'live',
    takenAt: now,
    engine: {
      health: 'missing',
      tone: 'bad',
      headline: healthHeadline('missing', null),
      version: null,
      pluginVersion: null,
      inStep: null,
      latest: 'not available',
      running: null,
      degraded: null,
      breakerOpen: null,
      crashloop: null,
      uptimeS: null,
      breached: [],
      heartbeatAgeS: null
    },
    harnesses: null,
    cards: [],
    inbox: [],
    today: { merged: null, open: null, blocks: null, blocksCapped: false },
    afk: { on: null, since: null },
    partial: { agents: false, inbox: false, dogfood: false, grants: false, defects: false },
    versions: { plugin: null, engine: null, client: null },
    update: { engine: null, client: null, checkedAt: null },
    updateCheck: null,
    projects: [],
    workspaces: [],
    quick: [],
    guards: { blocks: [], strip: new Array(24).fill(0), holds: [], holdWindowMin },
    ownerForce: { grants: [], refusals: [], refusalsTotal: 0 },
    mesh: { projects: [], heartbeats: [] },
    tasks: { available: false, note: null, windows: [] },
    defects: [],
    dogfood: [],
    diagnostics: emptyDiagnostics(),
    settings: [],
    sources: [{ name: 'engine', state: 'missing', message: 'anti-hall engine not found', ms: 0 }],
    ah: emptyAh(),
    agentBudget: { tokens: null, cacheReadPct: null }
  }
}

export async function buildSnapshot(deps: SnapshotDeps): Promise<Snapshot> {
  const { now } = deps
  if (!deps.exists) return missingSnapshot(now, deps.holdWindowMin)
  const sources: SourceReport[] = []

  // Engine health, version and diagnostics.
  const versionJson = await timed(sources, 'version', read(deps, 'version'))
  const statusJson = await timed(sources, 'status', read(deps, 'status'))
  const facts: StatusFacts | null = statusJson ? guarded(sources, 'status (parse)', null, () => parseStatus(statusJson)) : null
  const beat = await heartbeat(deps.engineHome, now)
  const health = engineHealth(facts, true)
  const engine: Engine = {
    health,
    tone: healthTone(health),
    headline: healthHeadline(health, facts),
    version: facts?.version ?? parseVersion(versionJson),
    pluginVersion: facts?.pluginVersion ?? null,
    inStep: facts?.inStep ?? null,
    latest: 'not available',
    running: facts?.running ?? (beat.alive && (beat.ageS ?? 1e9) < HEARTBEAT_STALE_S),
    degraded: facts?.degraded ?? null,
    breakerOpen: facts?.breakerOpen ?? null,
    crashloop: facts?.crashloop ?? null,
    uptimeS: facts?.uptimeS ?? null,
    breached: facts?.breached ?? [],
    heartbeatAgeS: beat.ageS
  }

  sources.push({ name: 'harness status', state: 'unavailable', message: 'not a read-only engine verb', ms: 0 })

  // Agents: one card per Primary, plus worktrees Orca reports done.
  const agentsJson = await timed(sources, 'query agents', read(deps, 'agents'))
  const root = await guardedAsync(sources, 'plugin root', null as string | null, () => pluginRoot(deps.engineHome))
  const agentBudget = await guardedAsync(sources, 'agent budget', { tokens: null as number | null, cacheReadPct: null as number | null }, async () =>
    parseAgentBudget(await engineDefaultText(root, 'agent_nudge.toml'), await engineDefaultText(root, 'agent_tracker.toml'))
  )
  const noAgents = { cards: [] as AgentCard[], totals: null, capped: false, transcripts: new Map<string, string>() }
  const parsedAgents = agentsJson
    ? guarded(sources, 'query agents (parse)', noAgents, () => parseAgents(agentsJson, { stuckAfterS: deps.stuckAfterS ?? DEFAULT_STUCK_AFTER_S, cacheReadPct: agentBudget.cacheReadPct }))
    : noAgents
  for (const c of parsedAgents.cards) c.startedAt = await guardedAsync(sources, 'session start', null as number | null, () => createdAt(parsedAgents.transcripts.get(c.id) ?? ''))
  const doneCards: AgentCard[] = deps.doneWorktrees.map((w) => ({
    id: w.id,
    role: 'Primary',
    kind: 'worktree',
    project: w.name,
    card: 'done-unarchived',
    title: w.name,
    projectPath: '',
    outcome: w.branch ? `done on ${w.branch}` : 'done',
    ageS: null,
    children: [],
    earlierChildren: 0,
    flags: []
  }))
  for (const c of parsedAgents.cards) c.title = titleFor(c.projectPath, deps.titles ?? [])
  const cards = [...parsedAgents.cards, ...doneCards]
  const names = new Map<string, string>()
  for (const c of parsedAgents.cards) {
    names.set(c.id, c.title ?? c.project)
    for (const k of c.children) names.set(k.id, k.label)
  }

  // Guards: blocks (engine), holds, grants and errors (log tail), refusals (metrics).
  const blocksJson = await timed(sources, 'query guard_blocks', read(deps, 'blocks'))
  const blocks = blocksJson ? guarded(sources, 'query guard_blocks (parse)', [] as Block[], () => parseBlocks(blocksJson)) : []
  const logText = await readTail(join(deps.engineHome, 'ah-engine.log'), LOG_TAIL_BYTES)
  sources.push({ name: 'engine log tail', state: logText ? 'ok' : 'unavailable', ms: 0, ...(logText ? {} : { message: 'no engine log' }) })
  const holds = guarded(sources, 'holds (log)', [] as Hold[], () => parseHolds(logText, now - deps.holdWindowMin * 60_000))
  const metricsJson = await timed(sources, 'metrics', read(deps, 'metrics'))
  const outcomesJson = await timed(sources, 'query outcomes', read(deps, 'outcomes'))
  const ah = outcomesJson ? guarded(sources, 'query outcomes (parse)', emptyAh(), () => parseOutcomes(outcomesJson)) : emptyAh()
  const refusals = metricsJson ? guarded(sources, 'metrics (parse)', [] as Refusal[], () => parseRefusals(metricsJson)) : []

  // Mesh: unread per mailbox of a few projects, heartbeats of harness workspaces.
  const projects: MeshProject[] = []
  const mail: MailItem[] = []
  const boxNames = new Map<string, string>([[OWNER_BOX, 'owner mailbox']])
  const folders = deps.meshFolders.slice(0, MAX_MESH_PROJECTS)
  // The roster is engine-wide (`--all`), so one read serves every project: it names each mailbox.
  let roster = emptyRoster()
  if (folders.length) {
    const r = await deps.run({ kind: 'read', verb: 'meshRoster' }, { cwd: folders[0] })
    sources.push(r.ok ? { name: 'mesh roster', state: 'ok', ms: r.ms } : { name: 'mesh roster', state: r.state, message: r.message, ms: r.ms })
    if (r.ok) roster = guarded(sources, 'mesh roster (parse)', emptyRoster(), () => parseMeshRoster(r.json))
  }
  const staleDays = deps.meshStaleDays ?? DEFAULT_MESH_STALE_DAYS
  for (const folder of folders) {
    const result = await deps.run({ kind: 'read', verb: 'meshUnread' }, { cwd: folder })
    sources.push(result.ok ? { name: `mesh unread (${baseName(folder)})`, state: 'ok', ms: result.ms } : { name: `mesh unread (${baseName(folder)})`, state: result.state, message: result.message, ms: result.ms })
    if (!result.ok) {
      projects.push({ folder: baseName(folder), name: baseName(folder), state: result.state, message: result.message, boxes: [], owner: null, broadcastUnread: 0 })
      continue
    }
    const parsed = guarded(sources, `mesh unread (${baseName(folder)}, parse)`, { boxes: [] as MeshBox[], broadcastUnread: 0 }, () => parseMeshUnread(result.json, boxNames))
    const adminUnread = parsed.boxes.filter((b) => b.id === OWNER_BOX).reduce((n, b) => n + b.unread, 0)
    const box = await guardedAsync(sources, `owner mailbox (${baseName(folder)}, parse)`, { mail: [] as MailItem[], error: null as string | null }, () => readMailbox(deps.run, folder, adminUnread, names))
    if (box.error) sources.push({ name: `owner mailbox (${baseName(folder)})`, state: 'unavailable', message: box.error, ms: 0 })
    mail.push(...box.mail)
    const others = parsed.boxes.filter((b) => b.id !== OWNER_BOX && (b.unread > 0 || b.needsReply > 0))
    projects.push({
      folder: baseName(folder),
      name: baseName(folder),
      state: 'ok',
      boxes: classifyMeshBoxes(others, roster, now, staleDays),
      owner: adminUnread > 0 || box.mail.length ? splitOwnerMail(adminUnread, box.mail) : null,
      broadcastUnread: parsed.broadcastUnread
    })
  }

  // Settings: the engine's registry and the person's settings file, read as files (the
  // `settings` verb is not read-only, so it is never run to read).
  const { settings, registryFound } = await guardedAsync(sources, 'settings (parse)', { settings: [] as Setting[], registryFound: false }, () => readSettings(deps.engineHome, deps.antiHallHome))
  sources.push({ name: 'settings registry', state: registryFound ? 'ok' : 'unavailable', ms: 0, ...(registryFound ? {} : { message: 'no settings registry found' }) })
  const quick: QuickSetting[] = QUICK_SETTINGS.map((q) => {
    const found = settings.find((s) => s.key === q.key)
    return found
      ? { ...found, label: q.label, state: 'ok' as const }
      : { key: q.key, section: q.key.split('.')[0]!, type: 'string' as const, value: null, defaultValue: null, source: '', safety: false, advanced: false, label: q.label, state: 'unavailable' as const }
  })

  // Defects, dogfood, GitHub.
  const defectRaw = await guardedAsync(sources, 'defect store (read)', [] as { fp: string; text: string }[], () => defectFiles(join(deps.antiHallHome, 'defects'), now))
  const defects = guarded(sources, 'defect store (parse)', [] as Defect[], () => parseDefects(defectRaw))
  sources.push({ name: 'defect store', state: 'ok', ms: 0 })
  const dogfoodText = await readSmall(join(deps.antiHallHome, 'dogfood-inbox.ndjson'), 4 * 1024 * 1024)
  sources.push({ name: 'dogfood inbox', state: dogfoodText === null ? 'unavailable' : 'ok', ms: 0, ...(dogfoodText === null ? { message: 'no dogfood inbox file' } : {}) })
  const dogfood = dogfoodText ? guarded(sources, 'dogfood inbox (parse)', [] as Dogfood[], () => parseDogfood(dogfoodText)) : []
  // PR counts: `gh status` lists only the branches of live sessions' checkouts, with no merge
  // events, so it cannot say how many PRs merged today or are open. No other read-only verb or
  // local file does either, so the tiles show "—" (null) instead of a false 0.
  sources.push({ name: 'PR counts', state: 'unavailable', message: 'no read-only engine verb or local file lists a repo\'s merged or open PRs', ms: 0 })

  // AFK, versions and updates: local files only, no network.
  const afk = parseAfk(await readSmall(join(deps.antiHallHome, 'afk.json'), 64 * 1024))
  const installedClient = parseInstalledClient(await readSmall(deps.installedPluginsFile ?? '', 1024 * 1024))
  const clientVersion = cleanVersion(facts?.pluginVersion) ?? installedClient
  const update = parseUpdate(await readSmall(join(deps.antiHallHome, 'version-check.json'), 64 * 1024), clientVersion, deps.updateCheck?.assetAvailable ? (deps.updateCheck.version ?? null) : null, cleanVersion(engine.version))

  // Task windows of live sessions.
  const liveSessions = new Set<string>()
  const projectOf = new Map<string, string>()
  for (const row of rowsOf(agentsJson)) {
    const kind = typeof row.kind === 'string' ? row.kind : ''
    if ((kind === 'main' || kind === 'workspace') && row.state !== 'done' && typeof row.agent === 'string') {
      liveSessions.add(row.agent.toLowerCase())
      projectOf.set(row.agent.toLowerCase(), typeof row.project === 'string' ? row.project : '')
    }
  }
  const rawTasks = await guardedAsync(sources, 'task snapshots (read)', [] as unknown[], () => taskSnapshots(deps.engineHome, liveSessions, snapshotSession))
  const windows = guarded(sources, 'task snapshots (parse)', [] as TaskWindow[], () => rawTasks
    .map((raw) => {
      const session = String((raw as { session?: unknown }).session ?? '').toLowerCase()
      return parseTaskSnapshot(raw, projectOf.get(session) ?? '')
    })
    .filter((w): w is NonNullable<typeof w> => w !== null)
    .sort((a, b) => b.updatedAt - a.updatedAt))

  // Plans: each live session's project task store.
  const plans: Plan[] = []
  for (const [session, projectPath] of projectOf) {
    const plan = await guardedAsync(sources, 'task store', null as Plan | null, async () => {
      const found = await taskStore(projectPath, session)
      return found ? parseTaskStore(found.json, projectPath, found.mtime) : null
    })
    if (plan) plans.push({ ...plan, session: plan.session || session })
  }
  plans.sort((a, b) => b.updatedAt - a.updatedAt)

  // The Live tab: each part is read on its own, and one that fails stays null.
  const live = new Map<string, LiveSession>()
  for (const [session, projectPath] of projectOf) {
    const card = parsedAgents.cards.find((c) => c.id.toLowerCase() === session)
    live.set(session, { project: card?.title ?? card?.project ?? baseName(projectPath), projectPath, transcript: parsedAgents.transcripts.get(card?.id ?? session) })
  }
  const checksJson = await timed(sources, 'query checks', read(deps, 'checks'))
  const procwatch = await guardedAsync(sources, 'process watch', null as ReturnType<typeof parseProcwatch>, async () => parseProcwatch(await readSmall(join(deps.engineHome, 'procwatch-report.json'), 1024 * 1024)))
  const insight: Insight = {
    sessions: await guardedAsync(sources, 'sessions (context, handovers)', null as Insight['sessions'], () => readSessions(deps.antiHallHome, live)),
    prs: await guardedAsync(sources, 'PRs and CI (local cache)', null as Insight['prs'], async () => {
      const text = await readGhState(deps.engineHome)
      sources.push({ name: 'gh cache', state: text === null ? 'unavailable' : 'ok', ms: 0, ...(text === null ? { message: 'no local GitHub cache' } : {}) })
      return text === null ? null : parseGhState(text)
    }),
    machine: await guardedAsync(sources, 'machine', null as Insight['machine'], async () => {
      const mem = await memoryFreePct()
      const disks = procwatch?.disks.length ? procwatch.disks : await homeDisk(deps.antiHallHome)
      if (!procwatch && !disks.length && mem === null) return null
      return { disks, memoryFreePct: mem, orphans: procwatch?.orphans ?? { count: 0, names: [] }, leaks: procwatch?.leaks ?? 0, breaches: procwatch?.breaches ?? [], reportAt: procwatch?.reportAt ?? null }
    }),
    rules: checksJson ? guarded(sources, 'query checks (parse)', null as Insight['rules'], () => parseChecks(checksJson, defects)) : null
  }

  const blocksToday = blocks.filter((b) => b.ts >= startOfDay(now))
  const blocksCapped = blocksJson !== null && blocksHasMore(blocksJson) && blocks.length > 0 && blocks[blocks.length - 1]!.ts >= startOfDay(now)
  const inboxInput = { holds, mail, defects, dogfood, doneWorktrees: deps.doneWorktrees, dogfoodSince: now - DOGFOOD_NEW_MS }
  const inbox: InboxItem[] = guarded(sources, 'inbox', [] as InboxItem[], () => buildInbox(inboxInput))
  const grants = guarded(sources, 'owner-force grants (log)', [] as Grant[], () => parseGrants(logText))

  const diagnostics: Diagnostics = { ...(facts?.diagnostics ?? emptyDiagnostics()), errors: guarded(sources, 'log errors', [] as LogLine[], () => parseLogErrors(logText)) }

  return {
    mode: 'live',
    takenAt: now,
    engine,
    harnesses: null,
    cards,
    inbox,
    today: { merged: null, open: null, blocks: blocksJson ? blocksToday.length : null, blocksCapped: blocksJson ? blocksCapped : false },
    afk,
    partial: { agents: parsedAgents.capped, inbox: inboxCapped(inboxInput), dogfood: dogfood.length > DOGFOOD_SHOWN, grants: grants.length > GRANTS_SHOWN, defects: defectRaw.length > DEFECT_FILE_CAP },
    versions: { plugin: null, engine: cleanVersion(engine.version), client: clientVersion },
    update,
    updateCheck: deps.updateCheck ?? null,
    projects: deps.projects ?? [],
    workspaces: deps.workspaces ?? [],
    quick,
    guards: { blocks, strip: hourStrip(blocks, now), holds, holdWindowMin: deps.holdWindowMin },
    ownerForce: { grants: grants.slice(0, GRANTS_SHOWN), refusals, refusalsTotal: refusals.reduce((n, r) => n + r.count, 0) },
    mesh: { projects, heartbeats: agentsJson ? guarded(sources, 'heartbeats', [] as Heartbeat[], () => parseHeartbeats(agentsJson)) : [] },
    tasks: {
      available: windows.length > 0,
      note: windows.length > 0 ? null : 'No readable task window for the live sessions',
      windows
    },
    defects,
    dogfood: dogfood.slice(0, DOGFOOD_SHOWN),
    diagnostics,
    settings,
    sources,
    ah,
    agentBudget,
    plans,
    insight
  }
}

function rowsOf(json: unknown): Record<string, unknown>[] {
  const rows = json && typeof json === 'object' ? (json as { rows?: unknown }).rows : null
  return Array.isArray(rows) ? (rows.filter((r) => r && typeof r === 'object') as Record<string, unknown>[]) : []
}

export type PulseDeps = {
  run: Runner
  exists: boolean
  engineHome: string
  antiHallHome: string
  now: number
  holdWindowMin: number
  /** Project checkouts whose owner mailbox counts (same as the snapshot's). */
  meshFolders: string[]
  readIds: ReadonlySet<string>
}

/** The status bar's reading, kept light: the heartbeat file for liveness, `version`, the owner
 *  mailbox of a few projects (`mesh unread`, a read-only verb) and the log tail for the held count.
 *  `needsYou` counts only owner-actionable items: the same definition as the Simple view's
 *  "Needs you" (see ownerActionable). Holds, defects, dogfood and finished worktrees are not in it. */
export async function buildPulse(deps: PulseDeps): Promise<Pulse> {
  if (!deps.exists) return { health: 'missing', tone: 'bad', version: null, needsYou: 0, held: 0 }
  // Each part is read on its own: a part that throws counts as nothing, never the whole pulse.
  const sink: SourceReport[] = []
  const beat = await guardedAsync(sink, 'heartbeat', { ageS: null as number | null, alive: false }, () => heartbeat(deps.engineHome, deps.now))
  const up = beat.alive && (beat.ageS ?? 1e9) < HEARTBEAT_STALE_S
  const version = await guardedAsync(sink, 'version', null as string | null, async () => {
    const r = await deps.run({ kind: 'read', verb: 'version' })
    return r.ok ? parseVersion(r.json) : null
  })
  const mail: MailItem[] = []
  for (const folder of deps.meshFolders.slice(0, MAX_MESH_PROJECTS)) {
    mail.push(
      ...(await guardedAsync(sink, 'mesh', [] as MailItem[], async () => {
        const result = await deps.run({ kind: 'read', verb: 'meshUnread' }, { cwd: folder })
        if (!result.ok) return []
        const parsed = parseMeshUnread(result.json, new Map([[OWNER_BOX, 'owner mailbox']]))
        return (await readMailbox(deps.run, folder, parsed.boxes.filter((b) => b.id === OWNER_BOX).reduce((n, b) => n + b.unread, 0), new Map())).mail
      }))
    )
  }
  const logText = await guardedAsync(sink, 'log', '', () => readTail(join(deps.engineHome, 'ah-engine.log'), 256 * 1024))
  const holds = guarded(sink, 'holds', [] as Hold[], () => parseHolds(logText, deps.now - deps.holdWindowMin * 60_000))
  const inbox = guarded(sink, 'inbox', [] as InboxItem[], () => buildInbox({ holds: [], mail, defects: [], dogfood: [], doneWorktrees: [], dogfoodSince: 0 }))
  const needsYou = ownerActionable(inbox).filter((i) => !deps.readIds.has(i.id)).length
  const health = up ? 'ok' : 'down'
  return { health, tone: up ? 'ok' : 'bad', version, needsYou, held: holds.length }
}
