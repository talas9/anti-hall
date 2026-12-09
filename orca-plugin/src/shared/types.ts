// The snapshot the worker builds and the panel draws. Plain JSON: it crosses plugin.request.

/** Why a source could not be read. `missing`: no engine at the path. `refused`: the engine
 *  answered but its role check turned the call down. `unavailable`: the verb exists but cannot
 *  answer here (no harness, no project store, no daemon), or no verb exposes the data. */
export type SourceState = 'ok' | 'missing' | 'refused' | 'timeout' | 'unavailable' | 'error'

export type SourceReport = { name: string; state: SourceState; message?: string; ms: number }

/** green / amber / red in the health pill. */
export type Tone = 'ok' | 'warn' | 'bad'

export type EngineHealth = 'ok' | 'degraded' | 'down' | 'missing'

export type Engine = {
  health: EngineHealth
  tone: Tone
  /** One line the person reads first. */
  headline: string
  version: string | null
  pluginVersion: string | null
  /** The engine and its plugin accept each other's versions (status `compat.ok`). */
  inStep: boolean | null
  /** Whether this is the newest release: no read-only, offline verb answers this. */
  latest: 'not available'
  running: boolean | null
  degraded: boolean | null
  breakerOpen: boolean | null
  crashloop: boolean | null
  uptimeS: number | null
  breached: string[]
  heartbeatAgeS: number | null
}

export type Diagnostics = {
  cpuPct: number | null
  cpuBudgetPct: number | null
  memMb: number | null
  memBudgetMb: number | null
  /** Hook round trip as the engine measures it (PreToolUse `judge` phase). */
  hookP50Ms: number | null
  hookP95Ms: number | null
  requests: number | null
  blocksTotal: number | null
  advisoriesTotal: number | null
  errors: LogLine[]
}

export type LogLine = { ts: number; kind: string; code: string; detail: string }

export type Harness = { name: string; active: boolean; detected: boolean; state: string; trusted: boolean }

export type AgentState = 'running' | 'waiting' | 'done' | 'idle' | 'unknown'

/** What a card says: working, idle, stuck (the engine flags it), done but not archived. */
export type CardState = 'working' | 'idle' | 'stuck' | 'done-unarchived'

export type Child = {
  id: string
  /** The engine's own kind: subagent, codex, teammate, heartbeat. */
  role: string
  label: string
  state: AgentState
  lastOutputS: number | null
  toolCalls: number
}

export type AgentCard = {
  id: string
  /** `Primary` or `child`. */
  role: 'Primary' | 'child'
  kind: string
  project: string
  /** The title Orca shows for the workspace (display name), else null: the slug is the fallback. */
  title: string | null
  /** The agent's working folder, for matching it to an Orca project. */
  projectPath: string
  card: CardState
  /** The last thing that happened, in a few words. */
  outcome: string
  /** Seconds since the agent last wrote anything. */
  ageS: number | null
  children: Child[]
  earlierChildren: number
  flags: string[]
  /** Tokens spent, cache reads weighted the way the engine weighs them (null when not tracked). */
  tokens?: number | null
  /** When its session started (its transcript's creation time), ms. */
  startedAt?: number | null
}

/** The per-agent token budget the engine's runtime nudges measure against (agent_nudge.runtime). */
export type AgentBudget = { tokens: number | null; cacheReadPct: number | null }

export type Block = {
  ts: number
  guard: string
  rule: string
  event: string
  tool: string
  /** First line of the engine's message, stripped of its stderr tail. */
  reason: string
  repeat: number
  session: string
  agent: string
}

export type Hold = { ts: number; event: string; what: string }

export type Grant = { ts: number; code: string; call: string[]; folder: string; session: string }

export type Refusal = { reason: string; count: number }

export type MeshBox = {
  id: string
  label: string
  unread: number
  count: number
  needsReply: number
  lastTs: number | null
  lastSender: string | null
  /** The workspace title from the roster; null when the roster does not know the box. */
  title: string | null
  /** True for a live agent's box. Archived, unknown and stale boxes are not live. */
  live: boolean
  /** Why a box is folded; null for a live one. */
  ended: 'archived' | 'stale' | 'unknown' | null
}

/** The owner's mailbox, human-needed messages apart from audit notes. */
export type MeshOwner = { unread: number; needsYou: number; notes: number }

export type MeshProject = {
  folder: string
  name: string
  state: SourceState
  message?: string
  boxes: MeshBox[]
  owner: MeshOwner | null
  broadcastUnread: number
}

export type Heartbeat = { id: string; project: string; state: AgentState; hostState: string; lastOutputS: number | null }

export type Task = { id: string; content: string; status: string; owner: string; blockedOn: string | null }

export type TaskWindow = {
  session: string
  project: string
  /** The checkout the session runs in, for scoping (empty when unknown). */
  projectPath?: string
  updatedAt: number
  active: Task[]
  backlog: number
  completed: number
}

/** One session's plan from its project task store (`<checkout>/.anti-hall/tasks/store/<session>.json`):
 *  done of done + window + blocked + backlog (dropped tasks leave the count). */
export type Plan = {
  session: string
  projectPath: string
  done: number
  total: number
  window: number
  blocked: number
  backlog: number
  /** The first window task by priority: what the session works on next. */
  next: string | null
  updatedAt: number
}

export type Defect = {
  fp: string
  project: string
  cls: string
  sev: string
  status: string
  lastSeen: number
  /** When it was first reported, ms (0 when unknown). */
  reportedAt: number
  component: string
  awaitingRuling: boolean
}

export type Dogfood = { id: string; ts: number; project: string; from: string; check: string; text: string }

export type InboxKind = 'hold' | 'consent' | 'message' | 'defect' | 'dogfood' | 'done-worktree'

/** What a button does: open a worktree. Nothing offers a copied command as its main action. */
export type InboxAction = { type: 'open'; label: string; workspaceId: string }

/** One message in the owner's mailbox, read without moving any cursor. */
export type MailItem = { projectPath: string; seq: number; hash: string; sender: string; body: string; ts: number; needsReply: boolean; unread: boolean }

export type InboxItem = {
  /** Stable across reads, so a mark-read sticks. */
  id: string
  kind: InboxKind
  /** Lower first. */
  priority: number
  title: string
  detail: string
  ts: number
  /** The checkout the item belongs to, when the source names one. */
  projectPath: string | null
  /** Project name, when the source names one. */
  projectName: string | null
  /** Waits on the owner personally (consent or owner-force request), not merely informative. */
  ownerAction: boolean
  /** The full text to show when the row opens. */
  body: string
  /** Who wrote it (mail only), human-readable. */
  sender: string | null
  /** Mailbox seq and checkout, for "Mark read" (mail only). */
  seq: number | null
  action: InboxAction | null
}

export type Today = {
  /** No read-only engine verb or local file lists a repo's merged or open PRs, so these stay null. */
  merged: number | null
  open: number | null
  blocks: number | null
  /** The engine returned a page, not everything: `blocks` is a floor ("200+"). */
  blocksCapped: boolean
}

/** AFK mode, machine-wide, from the engine's own state file (the `afk status` verb is owner-level). */
/** Lists the worker cut short, so their counts are floors ("N+"), not totals. */
export type Partial = { agents: boolean; inbox: boolean; dogfood: boolean; grants: boolean; defects: boolean }

export type Afk = { on: boolean | null; since: number | null }

/** The last `update --check-release` the person ran (or the hourly one, when allowed): what the
 *  updater said the newest release of the channel is. Cached in plugin storage. */
export type UpdateCheck = { checkedAt: number; version: string | null; tag: string | null; assetAvailable: boolean; error: string | null }

/** What the release check answered, shown plainly; `copy` is the command to type when the worker was refused. */
export type UpdateResult = { ok: boolean; action: string; message: string; refused?: boolean; copy?: string }

export type Versions = { plugin: string | null; engine: string | null; client: string | null }

/** Updates the engine's own local records show; each null when nothing local says. */
export type UpdateInfo = { engine: string | null; client: string | null; checkedAt: number | null }

/** An Orca project, for scoping the panel to the focused one. */
export type ScopeProject = { id: string; name: string; paths: string[]; names: string[] }
export type ScopeWorkspace = { id: string; name: string; branch: string | null; projectId: string }

export type Setting = {
  key: string
  section: string
  type: 'boolean' | 'number' | 'string'
  value: string | number | boolean | null
  defaultValue: string | number | boolean | null
  source: string
  /** A safety switch or guard: the panel shows the command, never runs it. */
  safety: boolean
  advanced: boolean
}

export type QuickSetting = Setting & { label: string; state: 'ok' | 'unavailable' }

export type Snapshot = {
  mode: 'live' | 'demo'
  takenAt: number
  engine: Engine
  harnesses: Harness[] | null
  cards: AgentCard[]
  inbox: InboxItem[]
  today: Today
  afk: Afk
  partial: Partial
  versions: Versions
  update: UpdateInfo
  updateCheck: UpdateCheck | null
  projects: ScopeProject[]
  workspaces: ScopeWorkspace[]
  quick: QuickSetting[]
  guards: {
    blocks: Block[]
    /** Blocks per hour for the last 24 hours, oldest first. */
    strip: number[]
    holds: Hold[]
    holdWindowMin: number
  }
  ownerForce: { grants: Grant[]; refusals: Refusal[]; refusalsTotal: number }
  mesh: { projects: MeshProject[]; heartbeats: Heartbeat[] }
  tasks: { available: boolean; note: string | null; windows: TaskWindow[] }
  defects: Defect[]
  dogfood: Dogfood[]
  diagnostics: Diagnostics
  settings: Setting[]
  sources: SourceReport[]
  ah: AhToday
  agentBudget: AgentBudget
  plans?: Plan[]
  /** The Advanced "Live" tab's data. Each part is read on its own: null means that source gave nothing. */
  insight?: Insight
}

/** One live session: how full its context is and its newest handover. */
export type SessionInsight = {
  session: string
  project: string
  projectPath: string
  /** Context fill 0-100 (null: no reading). `statusline`: the file the statusline wrote while the
   *  session ran. `transcript`: an estimate from the last reply's token usage over the window size. */
  contextPct: number | null
  contextAt: number | null
  contextSource: 'statusline' | 'transcript' | null
  handover: { date: string; seq: number | null; summary: string; tags: string[] } | null
}

/** The newest polled state of one checkout's branch from the engine's local GitHub cache. No request is made. */
export type PrInsight = {
  /** The checkout the poll watches, for scoping to a project. */
  root: string
  slug: string
  branch: string
  prNumber: number | null
  prState: string | null
  prTitle: string
  draft: boolean
  ciFailing: string[]
  ciRunning: number
  ciPassed: number
  ciTotal: number
  polledAt: number | null
}

export type MachineInsight = {
  /** Free disk of the volumes the process watch checked (or of the home volume). */
  disks: { path: string; free: string; level: string; pct: number | null }[]
  /** Free memory percent (macOS `kern.memorystatus_level`); null elsewhere. */
  memoryFreePct: number | null
  /** Orphaned and leaked processes the process watch found, and when it last looked. */
  orphans: { count: number; names: string[] }
  leaks: number
  /** Resource-limit breaches the watch logged (newest first). */
  breaches: { kind: string; name: string; usage: string; limit: string; ts: number }[]
  reportAt: number | null
}

export type RuleInsight = {
  /** Checks that advised or blocked in the window, most firings first. */
  top: { name: string; kind: string; fired: number; blocked: number; advised: number; misfires: number; openMisfires: number }[]
  /** Misfire reports (guard false positive or miss) that name no rule. */
  unassigned: number
  totalFired: number
}

export type Insight = {
  sessions: SessionInsight[] | null
  prs: PrInsight[] | null
  machine: MachineInsight | null
  rules: RuleInsight | null
}

/** What the status bar shows. */
/** Anti-hallucination counts of the engine's telemetry day (`query outcomes --window 1d`): every
 *  guard decision, all projects. Null when the engine did not answer. */
export type AhToday = {
  /** Start of the telemetry day (the engine counts in UTC days), ms. `checks` is the sum of every
   *  outcome, so it equals passed + warned + blocked + skipped + failed. */
  since: number | null
  checks: number | null
  blocked: number | null
  warned: number | null
  passed: number | null
  /** Decisions a check skipped, and ones that timed out or errored. */
  skipped: number | null
  failed: number | null
  /** Claims the claim-evidence check flagged as unproven. */
  claimsFlagged: number | null
}

export type Pulse = {
  health: EngineHealth
  tone: Tone
  version: string | null
  needsYou: number
  held: number
}

