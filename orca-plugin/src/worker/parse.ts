// Pure functions from the engine's JSON and log text to the panel's shapes. Every field is read
// defensively: the engine's JSON is not a versioned API, so a missing or renamed field gives a
// null or an empty list, never a throw.
import type {
  AgentCard,
  AgentState,
  Afk,
  Block,
  CardState,
  Child,
  Defect,
  Dogfood,
  Engine,
  EngineHealth,
  Grant,
  Heartbeat,
  Hold,
  InboxItem,
  MailItem,
  LogLine,
  MeshBox,
  MeshOwner,
  Refusal,
  Setting,
  Task,
  TaskWindow,
  Diagnostics,
  AhToday,
  Plan,
  Tone,
  UpdateCheck,
  UpdateInfo
} from '../shared/types.ts'

type Obj = Record<string, unknown>

const obj = (v: unknown): Obj => (v && typeof v === 'object' && !Array.isArray(v) ? (v as Obj) : {})
const arr = (v: unknown): unknown[] => (Array.isArray(v) ? v : [])
const str = (v: unknown): string => (typeof v === 'string' ? v : '')
const num = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null)
const bool = (v: unknown): boolean | null => (typeof v === 'boolean' ? v : null)

/** The last path segment, for labels: a folder name never shows a full path on screen. */
export function baseName(path: string): string {
  const parts = path.split(/[\\/]+/).filter(Boolean)
  return parts[parts.length - 1] ?? path
}

export function shortId(id: string): string {
  return id.length > 10 ? id.slice(0, 8) : id
}

// ---- version / status / harness ------------------------------------------------------------

export function parseVersion(json: unknown): string | null {
  const v = obj(json).version
  return typeof v === 'string' && v ? v : null
}

export type StatusFacts = Omit<Engine, 'health' | 'tone' | 'headline' | 'heartbeatAgeS' | 'latest'> & { diagnostics: Omit<Diagnostics, 'errors'> }

/** `ah-engine status --json`. */
export function parseStatus(json: unknown): StatusFacts {
  const s = obj(json)
  const budget = obj(s.budget)
  const summary = obj(s.summary)
  const health = obj(s.health)
  const breaker = obj(health.breaker)
  const crash = obj(health.crashloop)
  const compat = obj(s.compat)
  const memKb = num(s.mem_kb) ?? num(s.rss_kb)
  const judge = obj(obj(obj(s.phases).PreToolUse).judge)
  const us = (v: unknown) => (num(v) === null ? null : Math.round(num(v)! / 100) / 10)
  return {
    version: str(s.version) || null,
    pluginVersion: str(s.plugin_version) || null,
    inStep: typeof compat.ok === 'boolean' ? compat.ok : null,
    running: bool(s.running),
    degraded: bool(s.degraded),
    breakerOpen: typeof breaker.open === 'boolean' ? breaker.open : s.breaker === undefined ? null : str(s.breaker) === 'open',
    crashloop: typeof crash.tripped === 'boolean' ? crash.tripped : s.crashloop === undefined ? null : str(s.crashloop) !== 'clear',
    uptimeS: num(s.uptime_s),
    breached: arr(budget.breached).map(str).filter(Boolean),
    diagnostics: {
      cpuPct: num(budget.cpu_pct),
      cpuBudgetPct: num(budget.cpu_budget_pct),
      memMb: memKb === null ? num(budget.mem_mb) : Math.round(memKb / 1024),
      memBudgetMb: num(budget.mem_budget_mb),
      hookP50Ms: us(judge.p50_us),
      hookP95Ms: us(judge.p95_us),
      requests: num(summary.requests),
      blocksTotal: num(summary.blocks),
      advisoriesTotal: num(summary.advisories)
    }
  }
}

export function engineHealth(status: StatusFacts | null, found: boolean): EngineHealth {
  if (!found) return 'missing'
  if (!status || status.running === false) return 'down'
  if (status.breakerOpen || status.crashloop) return 'down'
  if (status.degraded || status.breached.length > 0 || status.inStep === false) return 'degraded'
  return 'ok'
}

export function healthTone(health: EngineHealth): Tone {
  return health === 'ok' ? 'ok' : health === 'degraded' ? 'warn' : 'bad'
}

export function healthHeadline(health: EngineHealth, status: StatusFacts | null): string {
  switch (health) {
    case 'missing':
      return 'anti-hall is not installed'
    case 'down':
      if (status?.breakerOpen) return 'Breaker open: guards fail open until it closes'
      if (status?.crashloop) return 'Held after repeated crashes'
      if (!status) return 'Engine not answering'
      return 'Engine not running'
    case 'degraded':
      if (status?.inStep === false) return 'Engine and plugin versions do not match'
      if (status?.breached.length) return `Running, over its ${status.breached.join(' and ')} budget`
      return 'Running, degraded'
    default:
      return 'Running'
  }
}

// ---- agents ----------------------------------------------------------------------------------

export function agentState(v: unknown): AgentState {
  const s = str(v)
  return s === 'running' || s === 'waiting' || s === 'done' || s === 'idle' ? s : 'unknown'
}

const MAX_DONE_CHILDREN = 3

/** `ah-engine query agents --json`: one card per Primary (role `primary`), with the agents whose
 *  `parent` names it. Running children first, then up to three finished ones. */
export function parseAgents(
  json: unknown,
  opts: { stuckAfterS: number; cacheReadPct?: number | null } = { stuckAfterS: DEFAULT_STUCK_AFTER_S }
): { cards: AgentCard[]; totals: { listed: number; live: number } | null; capped: boolean; transcripts: Map<string, string> } {
  const transcripts = new Map<string, string>()
  const doc = obj(json)
  const rows = arr(doc.rows).map(obj)
  const byParent = new Map<string, Obj[]>()
  for (const row of rows) {
    const parent = str(row.parent)
    if (!parent) continue
    const list = byParent.get(parent) ?? []
    list.push(row)
    byParent.set(parent, list)
  }
  const cards: AgentCard[] = rows
    .filter((r) => str(r.role) === 'primary')
    .map((r) => {
      const id = str(r.agent)
      const kids = (byParent.get(id) ?? []).map(toChild)
      const live = kids.filter((k) => k.state !== 'done')
      const done = kids.filter((k) => k.state === 'done').slice(0, MAX_DONE_CHILDREN)
      const shown = [...live, ...done]
      const flags = arr(r.flags)
        .map((f) => str(obj(f).signal))
        .filter(Boolean)
      const state = agentState(r.state)
      if (str(r.transcript)) transcripts.set(id, str(r.transcript))
      return {
        id,
        role: 'Primary' as const,
        kind: str(r.kind) || 'main',
        project: baseName(str(r.project)) || shortId(id),
        title: null,
        projectPath: str(r.project),
        card: cardState({ state, hostState: str(r.host_state), ageS: num(r.last_output_s), turnEnded: r.turn_ended === true, liveChildren: live.length, stuckAfterS: opts.stuckAfterS }),
        outcome: outcomeOf(r, live.length),
        ageS: num(r.last_output_s),
        children: shown,
        earlierChildren: Math.max(0, arr(r.children).length - shown.length),
        flags,
        tokens: agentTokens(r, opts.cacheReadPct ?? null),
        startedAt: null
      }
    })
    .sort((a, b) => cardRank(a.card) - cardRank(b.card) || (a.ageS ?? 1e12) - (b.ageS ?? 1e12))
  const summary = obj(obj(doc.meta).summary)
  const listed = num(summary.listed)
  const live = (num(summary.sessions_live) ?? 0) + (num(summary.subagents_live) ?? 0) + (num(summary.teammates_live) ?? 0)
  // the engine lists a page (`--limit`): more agents exist when it says so or its summary counts more than it sent
  const capped = doc.has_more === true || (listed !== null && listed > rows.length)
  return { cards, totals: listed === null ? null : { listed, live }, capped, transcripts }
}

/** An agent's spend as the engine's runtime nudge counts it: input, output and cache writes, plus
 *  cache reads at `cacheReadPct` percent. Null when the row carries no token counts. */
export function agentTokens(r: Record<string, unknown>, cacheReadPct: number | null): number | null {
  const parts = [num(r.tokens_in), num(r.tokens_out), num(r.cache_write)]
  const read = num(r.cache_read)
  if (parts.every((p) => p === null) && read === null) return null
  const base = parts.reduce<number>((n, p) => n + (p ?? 0), 0)
  return Math.round(base + (read ?? 0) * ((cacheReadPct ?? 100) / 100))
}

/** The per-agent token budget (`budget_tokens` of agent_nudge.runtime) and the cache-read weight
 *  (`cache_read_pct` of agent_tracker.limits), from the engine's shipped config text. */
export function parseAgentBudget(nudgeToml: string | null, trackerToml: string | null): { tokens: number | null; cacheReadPct: number | null } {
  const pick = (text: string | null, re: RegExp) => {
    const m = text ? re.exec(text) : null
    const v = m ? Number(m[1]) : NaN
    return Number.isFinite(v) && v >= 0 ? v : null
  }
  const runtime = nudgeToml ? nudgeToml.slice(Math.max(0, nudgeToml.indexOf('[agent_nudge.runtime]'))) : null
  return { tokens: pick(runtime, /\bbudget_tokens\s*=\s*(\d+)/), cacheReadPct: pick(trackerToml, /\bcache_read_pct\s*=\s*(\d+)/) }
}

/** Default for the `stuckMinutes` plugin setting, in seconds. The value used at run time comes
 *  from the setting (orca-plugin.json); this is only the fallback when settings cannot be read. */
export const DEFAULT_STUCK_AFTER_S = 20 * 60

export type CardInput = {
  state: AgentState
  hostState: string
  /** Seconds since the agent's transcript last grew. */
  ageS: number | null
  turnEnded: boolean
  liveChildren: number
  stuckAfterS: number
}

/** Stuck: silent for longer than the threshold, with open work (running, a busy host or live
 *  children), and not idle or waiting on the owner. The engine's own flags (e.g. a missing
 *  watcher) say nothing about inactivity and no longer make a card stuck. Working: running or
 *  its host is busy. Otherwise idle. */
export function cardState(i: CardInput): CardState {
  const openWork = i.state === 'running' || i.hostState === 'busy' || i.liveChildren > 0
  const quietByDesign = i.state === 'idle' || i.state === 'waiting' || i.state === 'done' || i.turnEnded
  if (openWork && !quietByDesign && i.ageS !== null && i.ageS > i.stuckAfterS) return 'stuck'
  if (i.state === 'running' || i.hostState === 'busy') return 'working'
  return 'idle'
}

function cardRank(c: CardState): number {
  return c === 'stuck' ? 0 : c === 'working' ? 1 : c === 'idle' ? 2 : 3
}

function outcomeOf(r: Obj, liveChildren: number): string {
  const step = str(r.step)
  if (step) return step.slice(0, 80)
  const parts: string[] = []
  const commits = num(r.commits) ?? 0
  const tests = num(r.tests_passed) ?? 0
  const errors = num(r.errors) ?? 0
  if (commits) parts.push(`${commits} commit${commits === 1 ? '' : 's'}`)
  if (tests) parts.push(`${tests} tests passed`)
  if (errors) parts.push(`${errors} error${errors === 1 ? '' : 's'}`)
  if (liveChildren) parts.push(`${liveChildren} agent${liveChildren === 1 ? '' : 's'} working`)
  return parts.join(' · ') || (r.turn_ended === true ? 'turn ended' : '—')
}

function toChild(row: Obj): Child {
  const id = str(row.agent)
  return {
    id,
    role: str(row.kind) || 'agent',
    label: str(row.name) || shortId(id),
    state: agentState(row.state),
    lastOutputS: num(row.last_output_s),
    toolCalls: num(row.tool_calls) ?? 0
  }
}

/** Harness workspaces' last sign of life, for the Mesh view. */
export function parseHeartbeats(json: unknown): Heartbeat[] {
  return arr(obj(json).rows)
    .map(obj)
    .filter((r) => str(r.kind) === 'workspace')
    .map((r) => ({
      id: str(obj(r.workspace).id) || str(r.agent),
      project: baseName(str(r.project)),
      state: agentState(r.state),
      hostState: str(r.host_state),
      lastOutputS: num(r.last_output_s)
    }))
    .sort((a, b) => (a.lastOutputS ?? 1e12) - (b.lastOutputS ?? 1e12))
}

// ---- guard blocks ----------------------------------------------------------------------------

/** The engine's block message without its stderr tail and repeat note: the first meaningful line. */
export function blockReason(message: string): string {
  const head = message.split('\n--- stderr ---')[0] ?? message
  const lines = head
    .split('\n')
    .map((l) => l.trim())
    .filter((l) => l && !/^This was blocked \d+ times/.test(l))
  return (lines[0] ?? '').replace(/^[⛔⚠️❌]\s*/u, '').slice(0, 400)
}

/** `ah-engine query guard_blocks --json`, newest first. */
export function parseBlocks(json: unknown): Block[] {
  return arr(obj(json).rows)
    .map(obj)
    .map((r) => ({
      ts: num(r.ts_ms) ?? 0,
      guard: str(r.guard) || str(r.rule) || 'guard',
      rule: str(r.rule),
      event: str(r.event),
      tool: str(r.tool),
      reason: blockReason(str(r.reason)),
      repeat: num(r.repeat) ?? 0,
      session: str(r.session),
      agent: str(r.agent)
    }))
    .sort((a, b) => b.ts - a.ts)
}

/** The engine listed fewer rows than it holds (`has_more`): any count made from them is a floor. */
export function blocksHasMore(json: unknown): boolean {
  return obj(json).has_more === true
}

/** Blocks per hour over the 24 hours before `now`, oldest first. */
export function hourStrip(blocks: readonly { ts: number }[], now: number, hours = 24): number[] {
  const strip = new Array<number>(hours).fill(0)
  const hour = 3_600_000
  for (const b of blocks) {
    const age = now - b.ts
    if (age < 0 || age >= hours * hour) continue
    strip[hours - 1 - Math.floor(age / hour)]! += 1
  }
  return strip
}

export function countBy<T>(items: readonly T[], key: (item: T) => string): { guard: string; count: number }[] {
  const counts = new Map<string, number>()
  for (const item of items) counts.set(key(item), (counts.get(key(item)) ?? 0) + 1)
  return [...counts.entries()].map(([guard, count]) => ({ guard, count })).sort((a, b) => b.count - a.count || a.guard.localeCompare(b.guard))
}

// ---- anti-hallucination today ---------------------------------------------------------------

const DAY_MS = 86_400_000

/** `ah-engine query outcomes --window 1d --json`: `rows` of {name, value} per decision outcome and
 *  the telemetry summary in `meta` (window.from_day in UTC days, invocations, advisory counters). */
export function parseOutcomes(json: unknown): AhToday {
  const doc = obj(json)
  const meta = obj(doc.meta)
  const by = new Map<string, number>()
  for (const r of arr(doc.rows).map(obj)) {
    const v = num(r.value)
    if (str(r.name) && v !== null) by.set(str(r.name), v)
  }
  const fromDay = num(obj(meta.window).from_day)
  const total = [...by.values()].reduce((n, v) => n + v, 0)
  const has = by.size > 0
  return {
    since: fromDay === null ? null : fromDay * DAY_MS,
    checks: has ? total : null,
    blocked: has ? (by.get('block') ?? 0) : null,
    warned: has ? (by.get('advise') ?? 0) : null,
    passed: has ? (by.get('allow') ?? 0) : null,
    skipped: has ? (by.get('skip') ?? 0) : null,
    failed: has ? total - (by.get('block') ?? 0) - (by.get('advise') ?? 0) - (by.get('allow') ?? 0) - (by.get('skip') ?? 0) : null,
    claimsFlagged: num(obj(obj(meta.advisory).claim_evidence).fired_claim)
  }
}

export function emptyAh(): AhToday {
  return { since: null, checks: null, blocked: null, warned: null, passed: null, skipped: null, failed: null, claimsFlagged: null }
}

// ---- engine log ----------------------------------------------------------------------------

/** One engine log line: `<ms>\t<kind>\t<code>\t<detail>`. */
export function splitLogLine(line: string): { ts: number; kind: string; code: string; detail: string } | null {
  const parts = line.split('\t')
  if (parts.length < 3) return null
  const ts = Number(parts[0])
  if (!Number.isFinite(ts) || ts <= 0) return null
  return { ts, kind: parts[1] ?? '', code: parts[2] ?? '', detail: parts.slice(3).join('\t') }
}

const HOLD_KIND = 'dispatch_capacity_hold'
const OWNER_FORCE_KIND = 'owner_force'
const GRANT_CODES = new Set(['minted', 'used', 'notice_failed'])

/** Holds (guard calls the engine held because no check could decide them) since `since`. */
export function parseHolds(logText: string, since: number): Hold[] {
  const out: Hold[] = []
  for (const line of logText.split('\n')) {
    const entry = splitLogLine(line)
    if (!entry || entry.kind !== HOLD_KIND || entry.ts < since) continue
    out.push({ ts: entry.ts, event: entry.code, what: entry.detail.trim() })
  }
  return out.sort((a, b) => b.ts - a.ts)
}

/** Owner-force grants: the engine logs every grant minted and used as
 *  `owner_force\t<code>\t<call JSON> in <folder> (session <id>)`. */
export function parseGrants(logText: string): Grant[] {
  const out: Grant[] = []
  for (const line of logText.split('\n')) {
    const entry = splitLogLine(line)
    if (!entry || entry.kind !== OWNER_FORCE_KIND || !GRANT_CODES.has(entry.code)) continue
    const m = /^(\[.*\]) in (.*) \(session ([^)]*)\)\s*$/.exec(entry.detail)
    let call: string[] = []
    if (m) {
      try {
        call = arr(JSON.parse(m[1]!)).map(str)
      } catch {
        call = [m[1]!]
      }
    }
    out.push({
      ts: entry.ts,
      code: entry.code,
      call: m ? call : [entry.detail],
      folder: m ? baseName(m[2]!.split(' <- ')[0]!) : '',
      session: m ? m[3]! : ''
    })
  }
  return out.sort((a, b) => b.ts - a.ts)
}

/** Owner-force refusals are counted, not logged: `owner_force_refused{reason}` in `metrics --json`. */
export function parseRefusals(json: unknown): Refusal[] {
  const counters = arr(obj(obj(json).metrics).counters)
  const out: Refusal[] = []
  for (const c of counters.map(obj)) {
    if (str(c.name) !== 'owner_force_refused') continue
    const reason = str(obj(c.labels).reason) || 'unknown'
    const count = num(c.value) ?? 0
    if (count > 0) out.push({ reason, count })
  }
  return out.sort((a, b) => b.count - a.count || a.reason.localeCompare(b.reason))
}

// ---- mesh -------------------------------------------------------------------------------------

const BROADCAST = /broadcast/i

/** `ah-engine mesh unread --json` (run inside a project): mailboxes with something unread or a reply
 *  owed, plus the broadcast box's unread kept apart (it only ever grows). */
export function parseMeshUnread(json: unknown, names: ReadonlyMap<string, string> = new Map()): { boxes: MeshBox[]; broadcastUnread: number } {
  let broadcastUnread = 0
  const boxes: MeshBox[] = []
  for (const row of arr(json).map(obj)) {
    const id = str(row.id)
    const unread = num(row.unread) ?? 0
    if (BROADCAST.test(id)) {
      broadcastUnread += unread
      continue
    }
    const needsReply = num(row.needsReply) ?? 0
    const last = obj(row.last)
    boxes.push({
      id,
      label: names.get(id) ?? shortId(id),
      unread,
      count: num(row.count) ?? 0,
      needsReply,
      lastTs: num(last.ts),
      lastSender: str(last.sender) || null,
      title: null,
      live: false,
      ended: null
    })
  }
  boxes.sort((a, b) => b.needsReply - a.needsReply || b.unread - a.unread || (b.lastTs ?? 0) - (a.lastTs ?? 0))
  return { boxes, broadcastUnread }
}

/** One workspace the roster knows: its title and whether it is archived. */
export type RosterEntry = { title: string | null; archived: boolean }
export type Roster = { byId: ReadonlyMap<string, RosterEntry>; byMeshId: ReadonlyMap<string, RosterEntry> }

export function emptyRoster(): Roster {
  return { byId: new Map(), byMeshId: new Map() }
}

/** `ah-engine mesh roster --all --json`: every workspace the engine knows, keyed by its workspace id
 *  and by its mesh id (a mailbox id is either). Archived = `appArchived`, or an archived source or hint.
 *  When several workspaces share one mesh id, the mesh id is live if any of them is. */
export function parseMeshRoster(json: unknown): Roster {
  const byId = new Map<string, RosterEntry>()
  const byMeshId = new Map<string, RosterEntry>()
  for (const row of arr(obj(json).workspaces).map(obj)) {
    const hints = arr(row.hints).map((h) => str(h))
    const entry: RosterEntry = {
      title: str(row.wsName).trim() || null,
      archived: row.appArchived === true || str(row.source) === 'archived' || hints.includes('archived')
    }
    const id = str(row.id)
    const meshId = str(row.meshId)
    if (id) byId.set(id, entry)
    const held = meshId ? byMeshId.get(meshId) : undefined
    if (meshId && (!held || (held.archived && !entry.archived))) byMeshId.set(meshId, entry)
  }
  return { byId, byMeshId }
}


/** Joins each mailbox to the roster and decides what is shown first and what folds away: a box is
 *  ended when its workspace is archived, stale when its last message is older than `staleDays`.
 *  A box the roster does not know is never live (no reply owed) but stays in view while it is recent.
 *  Live first, then by what needs a reply, unread and recency; ended boxes newest first. */
export function classifyMeshBoxes(boxes: readonly MeshBox[], roster: Roster, now: number, staleDays: number): MeshBox[] {
  const cutoff = now - staleDays * DAY_MS
  const out = boxes.map((b): MeshBox => {
    const entry = roster.byId.get(b.id) ?? roster.byMeshId.get(b.id)
    const archived = entry?.archived === true
    const stale = b.lastTs === null || b.lastTs < cutoff
    const ended: MeshBox['ended'] = archived ? 'archived' : stale ? 'stale' : null
    const live = entry !== undefined && !archived && !stale
    const title = entry?.title ?? null
    return { ...b, title, label: title ?? b.label, live, ended }
  })
  const rank = (b: MeshBox) => (b.live ? 0 : b.ended === null ? 1 : 2)
  out.sort((a, b) => rank(a) - rank(b) || (rank(a) === 2 ? 0 : (rank(a) === 0 ? b.needsReply - a.needsReply : 0) || b.unread - a.unread) || (b.lastTs ?? 0) - (a.lastTs ?? 0))
  return out
}

/** Audit notes the engine files in the owner's mailbox when it mints or uses an owner force. They
 *  report; they ask nothing. */
const AUDIT_NOTE = /^\s*owner[ -]force (?:minted|used)\b/i
export function isAuditNote(body: string): boolean {
  return AUDIT_NOTE.test(body)
}

/** The owner's unread mail split into what needs the person and audit notes (info only). */
export function splitOwnerMail(unread: number, mail: readonly MailItem[]): MeshOwner {
  const fresh = mail.filter((m) => m.unread)
  const notes = fresh.filter((m) => isAuditNote(m.body)).length
  const needsYou = fresh.filter((m) => m.needsReply && !isAuditNote(m.body)).length
  return { unread, needsYou, notes }
}

// ---- task windows -------------------------------------------------------------------------------

export const TASK_WINDOW = 5

/** One task snapshot the engine keeps per session (`task-snapshots/<session>-<hash>.json`, format
 *  3). Uses its newest variant. Null when the format is not one this reader knows. */
export function parseTaskSnapshot(json: unknown, projectPath: string): TaskWindow | null {
  const project = baseName(projectPath)
  const doc = obj(json)
  if (num(doc.format) !== 3) return null
  const variants = Object.values(obj(doc.variants)).map(obj)
  if (variants.length === 0) return null
  const newest = variants.reduce((a, b) => ((num(b.ms) ?? 0) > (num(a.ms) ?? 0) ? b : a))
  const tasks = arr(newest.tasks).map(obj)
  const toTask = (t: Obj): Task => ({
    id: str(t.id),
    content: str(t.content).slice(0, 200),
    status: str(t.status),
    owner: str(t.owner),
    blockedOn: str(t.blockedOn) || null
  })
  const inProgress = tasks.filter((t) => str(t.status) === 'in_progress').map(toTask)
  const pending = tasks.filter((t) => str(t.status) === 'pending').map(toTask)
  const ordered = [...inProgress, ...pending]
  return {
    session: str(doc.session),
    project,
    projectPath,
    updatedAt: num(newest.ms) ?? 0,
    active: ordered.slice(0, TASK_WINDOW),
    backlog: Math.max(0, ordered.length - TASK_WINDOW),
    completed: tasks.filter((t) => str(t.status) === 'completed').length
  }
}

const PLAN_STATES = ['done', 'window', 'blocked', 'backlog'] as const

/** One project task store file (format 1: `tasks[]` of {n, p, title, state}). Null when it holds no
 *  counted task or is not a format this reader knows. */
export function parseTaskStore(json: unknown, projectPath: string, updatedAt: number): Plan | null {
  const doc = obj(json)
  if (num(doc.format) !== 1) return null
  const tasks = arr(doc.tasks).map(obj)
  const count = (state: string) => tasks.filter((t) => str(t.state) === state).length
  const [done, window, blocked, backlog] = PLAN_STATES.map(count) as [number, number, number, number]
  const total = done + window + blocked + backlog
  if (total === 0) return null
  const next = tasks
    .filter((t) => str(t.state) === 'window')
    .sort((a, b) => (num(a.p) ?? 9) - (num(b.p) ?? 9) || (num(a.n) ?? 0) - (num(b.n) ?? 0))[0]
  return { session: str(doc.session), projectPath, done, total, window, blocked, backlog, next: next ? str(next.title).slice(0, 200) || null : null, updatedAt }
}

/** The session id at the front of a snapshot file name (`<uuid>-<8 hex>.json`). */
export function snapshotSession(fileName: string): string | null {
  const m = /^([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})-[0-9a-f]+\.json$/i.exec(fileName)
  return m ? m[1]!.toLowerCase() : null
}

// ---- engine log errors -------------------------------------------------------------------------

const ERROR_KIND = /(error|fail|panic|crash|fatal)/i
const ERROR_SKIP = new Set(['fail_open', 'client_fail_open'])

/** Lines of the engine log tail whose kind names an error, newest first. */
export function parseLogErrors(logText: string, limit = 30): LogLine[] {
  const out: LogLine[] = []
  for (const line of logText.split('\n')) {
    const e = splitLogLine(line)
    if (!e || ERROR_SKIP.has(e.kind) || !ERROR_KIND.test(e.kind)) continue
    out.push({ ts: e.ts, kind: e.kind, code: e.code, detail: e.detail.slice(0, 300) })
  }
  return out.sort((a, b) => b.ts - a.ts).slice(0, limit)
}

// ---- settings ----------------------------------------------------------------------------------

const SAFETY_SECTIONS = new Set(['safety', 'guards'])

function settingType(v: unknown): Setting['type'] {
  return typeof v === 'boolean' ? 'boolean' : typeof v === 'number' ? 'number' : 'string'
}

function scalar(v: unknown): string | number | boolean | null {
  return typeof v === 'string' || typeof v === 'number' || typeof v === 'boolean' ? v : v === null || v === undefined ? null : JSON.stringify(v)
}

/** The registry entries of the engine's `settings_cli.toml`: each `[settings_cli.items]` value is a
 *  JSON object written as a TOML basic string. Only that array is read. */
export function parseSettingsRegistry(toml: string): RegistryEntry[] {
  const start = toml.indexOf('[settings_cli.items]')
  if (start < 0) return []
  const rest = toml.slice(start)
  const next = rest.indexOf('\n[', 1)
  const block = next < 0 ? rest : rest.slice(0, next)
  const out: RegistryEntry[] = []
  for (const line of block.split('\n')) {
    const m = /^\s*("(?:[^"\\]|\\.)*")\s*,?\s*$/.exec(line)
    if (!m) continue
    try {
      const e = obj(JSON.parse(JSON.parse(m[1]!)))
      const section = str(e.section)
      const key = str(e.key)
      if (!section || !key) continue
      out.push({ section, key, type: str(e.type), defaultValue: scalar(e.default), locked: e.locked === true, advanced: e.advanced === true })
    } catch {
      // not a registry line
    }
  }
  return out
}

export type RegistryEntry = { section: string; key: string; type: string; defaultValue: string | number | boolean | null; locked: boolean; advanced: boolean }

/** The person's settings file (`~/.anti-hall/settings.json`): `{section: {key: value}}`, keys may be
 *  dotted. Values set in the environment or a project file are not visible here. */
export function parseUserSettings(text: string | null): Map<string, unknown> {
  const out = new Map<string, unknown>()
  if (!text) return out
  let doc: Obj
  try {
    doc = obj(JSON.parse(text))
  } catch {
    return out
  }
  for (const [section, keys] of Object.entries(doc)) {
    for (const [key, value] of Object.entries(obj(keys))) out.set(`${section}.${key}`, value)
  }
  return out
}

/** Registry plus file values: one row per known setting, a safety switch when its section is
 *  `safety` or `guards` or the registry marks it locked. Keys only in the file are listed too. */
export function mergeSettings(registry: readonly RegistryEntry[], user: ReadonlyMap<string, unknown>): Setting[] {
  const out: Setting[] = []
  const seen = new Set<string>()
  for (const r of registry) {
    const key = `${r.section}.${r.key}`
    if (seen.has(key)) continue
    seen.add(key)
    const inFile = user.has(key)
    const value = inFile ? scalar(user.get(key)) : r.defaultValue
    out.push({
      key,
      section: r.section,
      type: r.type === 'boolean' ? 'boolean' : r.type === 'number' ? 'number' : settingType(value),
      value,
      defaultValue: r.defaultValue,
      source: inFile ? 'file' : 'default',
      safety: SAFETY_SECTIONS.has(r.section) || r.locked,
      advanced: r.advanced
    })
  }
  for (const [key, raw] of user) {
    if (seen.has(key) || raw === null || typeof raw === 'object') continue
    const section = key.split('.')[0] ?? ''
    out.push({ key, section, type: settingType(raw), value: scalar(raw), defaultValue: null, source: 'file', safety: SAFETY_SECTIONS.has(section), advanced: true })
  }
  return out.sort((a, b) => a.key.localeCompare(b.key))
}

export function differsFromDefault(s: Setting): boolean {
  return s.defaultValue !== null && String(s.value) !== String(s.defaultValue)
}

// ---- defects, dogfood, GitHub ------------------------------------------------------------------

const ms = (v: unknown): number => {
  const t = Date.parse(str(v))
  return Number.isFinite(t) ? t : 0
}

/** One defect from its store file (`~/.anti-hall/defects/<fp>.jsonl`): `report` lines and `ruling`
 *  lines. Its status is the latest ruling's, else open; it awaits a ruling while it has none. */
export function parseDefectFile(fp: string, text: string): Defect | null {
  let first: Obj | null = null
  let status = 'open'
  let rulings = 0
  let lastSeen = 0
  for (const line of text.split('\n')) {
    if (!line.trim()) continue
    let r: Obj
    try {
      r = obj(JSON.parse(line))
    } catch {
      continue
    }
    lastSeen = Math.max(lastSeen, ms(r.at))
    if (str(r.t) === 'report' && !first) first = r
    if (str(r.t) === 'ruling') {
      rulings += 1
      if (str(r.status)) status = str(r.status)
    }
  }
  if (!first) return null
  return {
    fp,
    project: str(first.proj),
    cls: str(first.class) || 'other',
    sev: str(first.sev) || 'p2',
    status,
    lastSeen,
    reportedAt: ms(first.at),
    component: str(first.component),
    awaitingRuling: status === 'open' && rulings === 0
  }
}

export function parseDefects(files: readonly { fp: string; text: string }[]): Defect[] {
  return files
    .map((f) => parseDefectFile(f.fp, f.text))
    .filter((d): d is Defect => d !== null)
    .sort((a, b) => b.lastSeen - a.lastSeen)
}

/** A short stable id for a line, so a mark-read survives rereads. */
export function lineId(text: string): string {
  let h = 2166136261
  for (let i = 0; i < text.length; i++) h = Math.imul(h ^ text.charCodeAt(i), 16777619)
  return (h >>> 0).toString(16).padStart(8, '0')
}

/** The dogfood inbox (`~/.anti-hall/dogfood-inbox.ndjson`): one JSON report per line. */
export function parseDogfood(text: string): Dogfood[] {
  const out: Dogfood[] = []
  for (const line of text.split('\n')) {
    if (!line.trim()) continue
    let d: Obj
    try {
      d = obj(JSON.parse(line))
    } catch {
      continue
    }
    const body = str(d.text)
    if (!body) continue
    out.push({
      id: lineId(line),
      ts: ms(d.ts),
      project: str(d.project),
      from: str(d.from),
      check: str(d.check),
      text: body.slice(0, 400)
    })
  }
  return out.sort((a, b) => b.ts - a.ts)
}

/** Local midnight of the day `now` falls on. */
export function startOfDay(now: number): number {
  const d = new Date(now)
  d.setHours(0, 0, 0, 0)
  return d.getTime()
}

// ---- the inbox -----------------------------------------------------------------------------------

export type InboxInput = {
  holds: readonly Hold[]
  /** The owner mailbox's messages per project checkout (`projectPath` is that checkout). */
  mail: readonly MailItem[]
  defects: readonly Defect[]
  dogfood: readonly Dogfood[]
  doneWorktrees: readonly { id: string; name: string; branch: string | null }[]
  dogfoodSince: number
}

/** Everything that waits on the owner, most urgent first: holds, then consent requests in the
 *  owner's mailbox, defects awaiting a ruling (by severity), new dogfood reports, then worktrees
 *  that are done but not archived. */
export function buildInbox(input: InboxInput): InboxItem[] {
  const items: InboxItem[] = []
  for (const h of input.holds.slice(0, INBOX_CAP.holds)) {
    items.push({
      id: `hold:${h.ts}:${h.what}`,
      kind: 'hold',
      priority: 0,
      title: `Held: ${h.what || 'a guard call'}`,
      detail: `${h.event || 'tool call'} waited because no check could decide it`,
      ts: h.ts,
      projectPath: null,
      projectName: null,
      ownerAction: false,
      body: `${h.what || 'A guard call'} (${h.event || 'tool call'}) waited because no check could decide it.`,
      sender: null,
      seq: null,
      action: null
    })
  }
  for (const m of input.mail.filter((x) => x.unread).slice(0, INBOX_CAP.mail)) {
    // only a message that asks the owner something (needsReply: a consent request or a question) needs them
    items.push({
      id: `mail:${m.projectPath}:${m.hash}`,
      kind: m.needsReply ? 'consent' : 'message',
      priority: m.needsReply ? 1 : 2.9,
      title: firstLineOf(m.body) || 'Message',
      detail: `from ${m.sender}`,
      ts: m.ts,
      projectPath: m.projectPath,
      projectName: baseName(m.projectPath) || null,
      ownerAction: m.needsReply,
      body: m.body,
      sender: m.sender,
      seq: m.seq,
      action: null
    })
  }
  const sevRank: Record<string, number> = { p0: 0, p1: 1, p2: 2 }
  for (const d of input.defects.filter((x) => x.awaitingRuling).slice(0, INBOX_CAP.defects)) {
    items.push({
      id: `defect:${d.fp}`,
      kind: 'defect',
      priority: 2 + (sevRank[d.sev] ?? 2) / 10,
      title: `${d.sev.toUpperCase()} ${d.cls}${d.component ? ` in ${d.component}` : ''}`,
      detail: `Defect ${d.fp} from ${d.project || 'a project'} awaits a ruling`,
      ts: d.lastSeen,
      projectPath: null,
      projectName: d.project || null,
      ownerAction: false,
      body: [`Class: ${d.cls}`, d.component ? `Component: ${d.component}` : '', `Severity: ${d.sev}`, `Status: ${d.status}`, d.project ? `Project: ${d.project}` : '', `Fingerprint: ${d.fp}`].filter(Boolean).join('\n'),
      sender: null,
      seq: null,
      action: null
    })
  }
  for (const f of input.dogfood.filter((x) => x.ts >= input.dogfoodSince).slice(0, INBOX_CAP.dogfood)) {
    items.push({
      id: `dogfood:${f.id}`,
      kind: 'dogfood',
      priority: 3,
      title: f.check ? `${f.check}: ${f.text}` : f.text,
      detail: [f.from, f.project].filter(Boolean).join(' · '),
      ts: f.ts,
      projectPath: null,
      projectName: f.project || null,
      ownerAction: false,
      body: f.text,
      sender: f.from || null,
      seq: null,
      action: null
    })
  }
  for (const w of input.doneWorktrees) {
    items.push({
      id: `done:${w.id}`,
      kind: 'done-worktree',
      priority: 4,
      title: `${w.name} is done but not archived`,
      detail: w.branch ? `Branch ${w.branch}` : 'Finished worktree',
      ts: 0,
      projectPath: null,
      projectName: w.name,
      ownerAction: false,
      body: w.branch ? `Branch ${w.branch} is finished and still open in Orca.` : 'This worktree is finished and still open in Orca.',
      sender: null,
      seq: null,
      action: { type: 'open', label: 'Open worktree', workspaceId: w.id }
    })
  }
  return items.sort((a, b) => a.priority - b.priority || b.ts - a.ts)
}


/** How many items buildInbox keeps per category; more than this and the inbox count is a floor. */
export const INBOX_CAP = { holds: 10, mail: 15, defects: 15, dogfood: 15 } as const

/** True when buildInbox dropped items because a category exceeded its cap. */
export function inboxCapped(input: InboxInput): boolean {
  return (
    input.holds.length > INBOX_CAP.holds ||
    input.mail.filter((x) => x.unread).length > INBOX_CAP.mail ||
    input.defects.filter((x) => x.awaitingRuling).length > INBOX_CAP.defects ||
    input.dogfood.filter((x) => x.ts >= input.dogfoodSince).length > INBOX_CAP.dogfood
  )
}

/** What waits on the owner personally: the Simple view's "Needs you" and the status bar count.
 *  Only consent and owner-force requests (owner-mailbox messages). Capacity holds, defects,
 *  dogfood reports and finished worktrees are not owner-actionable: Advanced lists them. */
export function ownerActionable<T extends { ownerAction: boolean }>(items: readonly T[]): T[] {
  return items.filter((i) => i.ownerAction)
}

// ---- versions, updates and AFK -------------------------------------------------------------------

/** `1.2.3`, `v1.2.3` or `1.2.3+build` as numbers; null when it is not a dotted version. */
function versionParts(v: string | null | undefined): number[] | null {
  const m = /^v?(\d+(?:\.\d+)*)/.exec((v ?? '').trim())
  return m ? m[1]!.split('.').map(Number) : null
}

/** -1, 0 or 1; null when either side is not a version. */
export function compareVersions(a: string | null | undefined, b: string | null | undefined): number | null {
  const x = versionParts(a)
  const y = versionParts(b)
  if (!x || !y) return null
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    const d = (x[i] ?? 0) - (y[i] ?? 0)
    if (d !== 0) return d < 0 ? -1 : 1
  }
  return 0
}

/** Version without a leading `v` and without build metadata (`0.3.46+abc` -> `0.3.46`). */
export function cleanVersion(v: string | null | undefined): string | null {
  const m = versionParts(v)
  return m ? m.join('.') : null
}

/** The anti-hall client (Claude/Codex plugin) version from Claude's `installed_plugins.json`. */
export function parseInstalledClient(text: string | null): string | null {
  if (!text) return null
  try {
    const plugins = obj(obj(JSON.parse(text)).plugins)
    for (const [key, list] of Object.entries(plugins)) {
      if (!/^anti-hall@/.test(key)) continue
      for (const entry of arr(list).map(obj)) {
        const v = cleanVersion(str(entry.version))
        if (v) return v
      }
    }
  } catch {
    // unreadable: no client version
  }
  return null
}

/** The engine's own version-alert cache (`version-check.json`: `{"latest":"v0.310.0","checkedAt":ms}`).
 *  That cache tracks the anti-hall client release. Nothing local records a newer engine build, so
 *  `engine` is always null: the panel shows no engine update rather than guess one. */
export function parseUpdate(versionCheckText: string | null, clientVersion: string | null, engineLatest: string | null = null, engineVersion: string | null = null): UpdateInfo {
  let latest: string | null = null
  let checkedAt: number | null = null
  if (versionCheckText) {
    try {
      const j = obj(JSON.parse(versionCheckText))
      latest = cleanVersion(str(j.latest))
      checkedAt = num(j.checkedAt)
    } catch {
      // unreadable cache: no update known
    }
  }
  const clientNewer = latest !== null && compareVersions(latest, clientVersion) === 1
  const engineNewer = engineLatest !== null && compareVersions(engineLatest, engineVersion) === 1
  return { engine: engineNewer ? cleanVersion(engineLatest) : null, client: clientNewer ? latest : null, checkedAt }
}

/** `~/.anti-hall/afk.json`: `{"on":bool,"since":ms,...}`. */
export function parseAfk(text: string | null): Afk {
  if (!text) return { on: null, since: null }
  try {
    const j = obj(JSON.parse(text))
    return { on: typeof j.on === 'boolean' ? j.on : null, since: num(j.since) }
  } catch {
    return { on: null, since: null }
  }
}

/** One `update --check-release` answer (`{channel, tag, version, asset_available, ...}`) as the cached check. */
export function parseUpdateCheck(json: unknown, now: number): UpdateCheck {
  const j = obj(json)
  return {
    checkedAt: now,
    version: cleanVersion(str(j.version)) ?? cleanVersion(str(j.tag).replace(/^ah-engine-/, '')),
    tag: str(j.tag) || null,
    assetAvailable: j.asset_available === true,
    error: str(j.error) || null
  }
}

/** A stored check as the panel may trust it: the right shape, else null. */
export function readStoredCheck(value: unknown): UpdateCheck | null {
  const j = obj(value)
  const at = num(j.checkedAt)
  if (at === null) return null
  return { checkedAt: at, version: str(j.version) || null, tag: str(j.tag) || null, assetAvailable: j.assetAvailable === true, error: str(j.error) || null }
}

function firstLineOf(text: string): string {
  return (text.split('\n').find((l) => l.trim()) ?? '').trim().slice(0, 140)
}

/** A mailbox sender as a person would say it: the engine, an agent's workspace title, or a role.
 *  `names` maps an agent id (or its leading hex) to the workspace title. */
export function senderLabel(sender: string, names: ReadonlyMap<string, string>): string {
  if (sender === 'ah-engine') return 'the anti-hall engine'
  if (sender === 'admin') return 'you'
  const hex = /^(?:primary|agent|ws)-([0-9a-f]{6,})$/i.exec(sender)?.[1] ?? (/^[0-9a-f]{8,}/i.test(sender) ? sender : null)
  if (hex) for (const [id, name] of names) if (id.toLowerCase().startsWith(hex.toLowerCase())) return name
  const role = /^(primary|child|codex|teammate|subagent)\b/i.exec(sender)?.[1]
  return role ? `a ${role.toLowerCase()}` : 'an agent'
}

/** The mailbox reader's rows (`mesh read admin`, one JSON object per message) as MailItems. The
 *  newest `unread` of them are unread: the engine's cursor counts from the oldest unread to the newest. */
export function parseMail(rows: unknown, unread: number, projectPath: string, names: ReadonlyMap<string, string>): MailItem[] {
  const list = arr(rows)
    .map(obj)
    .filter((r) => str(r.body) && r.isHeartbeat !== true)
  list.sort((a, b) => (num(a.seq) ?? 0) - (num(b.seq) ?? 0))
  const firstUnread = Math.max(0, list.length - unread)
  return list
    .map((r, i) => ({
      projectPath,
      seq: num(r.seq) ?? 0,
      hash: str(r.hash) || `seq:${num(r.seq) ?? i}`,
      sender: senderLabel(str(r.sender), names),
      body: str(r.body),
      ts: num(r.ts) ?? 0,
      needsReply: r.needsReply === true,
      unread: i >= firstUnread
    }))
    .reverse()
}
