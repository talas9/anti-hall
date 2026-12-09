// Readers for the Advanced "Live" tab: sessions (context and last handover), PRs and CI from the
// engine's local GitHub cache, the machine (process watch, disk, memory) and the rules that fired.
// Everything here reads local files or an engine answer already fetched; nothing makes a request.
// Each parser takes plain text or parsed JSON and never throws on an unknown shape.
import { execFile } from 'node:child_process'
import { statfs } from 'node:fs/promises'
import { homedir } from 'node:os'
import { dirname, join } from 'node:path'
import type { Defect, MachineInsight, PrInsight, RuleInsight, SessionInsight } from '../shared/types.ts'
import { readSmall, readTail } from './files.ts'

type Obj = Record<string, unknown>
const obj = (v: unknown): Obj => (v && typeof v === 'object' && !Array.isArray(v) ? (v as Obj) : {})
const arr = (v: unknown): unknown[] => (Array.isArray(v) ? v : [])
const str = (v: unknown): string => (typeof v === 'string' ? v : '')
const num = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null)

// ---- sessions ------------------------------------------------------------------------------------

/** `~/.anti-hall/context-pct/<session>.json`: `{ pct, usedTokens, maxTokens, ts }`, written by the statusline. */
export function parseContextPct(text: string | null): { pct: number; ts: number } | null {
  if (!text) return null
  try {
    const j = obj(JSON.parse(text))
    const pct = num(j.pct)
    const ts = num(j.ts)
    return pct === null || pct < 0 || pct > 100 || ts === null ? null : { pct: Math.round(pct), ts }
  } catch {
    return null
  }
}

/** A handover index row: `- <date> · <session> · seq N · <summary> · [tags] · [main](path)`. The newest
 *  row (they are appended, so the last) whose session starts with `session`'s first eight characters. */
export function parseHandoverIndex(text: string, session: string): SessionInsight['handover'] {
  const key = session.slice(0, 8).toLowerCase()
  if (key.length < 8) return null
  let found: SessionInsight['handover'] = null
  for (const line of text.split('\n')) {
    if (!line.startsWith('- ')) continue
    const parts = line.slice(2).split(' · ')
    if (parts.length < 4) continue
    const date = parts[0]!.trim()
    if (!/^\d{4}-\d{2}-\d{2}$/.test(date) || !parts[1]!.toLowerCase().startsWith(key)) continue
    const seq = /^seq (\d+)$/.exec(parts[2]!.trim())
    const isTags = (p: string) => /^\[[^\]]*\]$/.test(p.trim())
    const isLink = (p: string) => /^\[[^\]]*\]\([^)]*\)$/.test(p.trim())
    const tagsPart = parts.slice(3).find(isTags)
    const summary = parts
      .slice(3)
      .filter((p) => !isTags(p) && !isLink(p))
      .join(' · ')
      .replace(/\*\*/g, '')
      .replace(/`/g, '')
      .trim()
    if (!summary) continue
    found = { date, seq: seq ? Number(seq[1]) : null, summary, tags: tagsPart ? tagsPart.trim().slice(1, -1).split(',').map((t) => t.trim()).filter(Boolean) : [] }
  }
  return found
}

/** The handover index of the project that holds `projectPath`: the folder itself, else a parent that has one. */
export async function readHandoverIndex(projectPath: string): Promise<string | null> {
  if (!projectPath.startsWith('/')) return null
  let dir = projectPath
  for (let i = 0; i < 6; i++) {
    const text = await readSmall(join(dir, '.anti-hall', 'handovers', 'INDEX.md'), 2 * 1024 * 1024)
    if (text !== null) return text
    const up = dirname(dir)
    if (up === dir) break
    dir = up
  }
  return null
}

/** The tokens in a session's context at its last reply: input + cache read + cache creation of the
 *  newest main-thread assistant usage in the transcript tail (what Claude counts as context). */
export function parseTranscriptContext(tail: string): { tokens: number; ts: number } | null {
  let best: { tokens: number; ts: number } | null = null
  for (const line of tail.split('\n')) {
    if (!line.includes('"usage"')) continue
    try {
      const j = obj(JSON.parse(line))
      if (j.type !== 'assistant' || j.isSidechain === true) continue
      const u = obj(obj(j.message).usage)
      const tokens = (num(u.input_tokens) ?? 0) + (num(u.cache_read_input_tokens) ?? 0) + (num(u.cache_creation_input_tokens) ?? 0)
      const ts = Date.parse(str(j.timestamp))
      if (tokens > 0 && Number.isFinite(ts)) best = { tokens, ts }
    } catch {
      // a cut first line or a non-JSON line
    }
  }
  return best
}

/** The window the engine inferred for a session (`<session>.inferred-1m.json` means a 1M window), else
 *  the statusline's own `maxTokens`, else Claude's standard 200k. */
export const DEFAULT_WINDOW = 200_000
export const INFERRED_WINDOW = 1_000_000

export type LiveSession = { project: string; projectPath: string; transcript?: string }

export async function readSessions(antiHallHome: string, live: ReadonlyMap<string, LiveSession>, now = Date.now()): Promise<SessionInsight[]> {
  const indexes = new Map<string, string | null>()
  const out: SessionInsight[] = []
  for (const [session, where] of live) {
    if (!/^[0-9a-f-]{36}$/i.test(session)) continue
    const fromStatusline = parseContextPct(await readSmall(join(antiHallHome, 'context-pct', `${session}.json`), 4096))
    let ctx: { pct: number; ts: number; source: 'statusline' | 'transcript' } | null = fromStatusline && now - fromStatusline.ts < 30 * 60_000 ? { ...fromStatusline, source: 'statusline' } : null
    if (!ctx && where.transcript?.startsWith('/')) {
      const used = parseTranscriptContext(await readTail(where.transcript, 1024 * 1024))
      if (used) {
        const inferred = (await readSmall(join(antiHallHome, 'context-pct', `${session}.inferred-1m.json`), 4096)) !== null
        // a reply past 200k tokens proves the window is the larger one
        const window = inferred || used.tokens > DEFAULT_WINDOW ? INFERRED_WINDOW : DEFAULT_WINDOW
        ctx = { pct: Math.min(100, Math.round((used.tokens / window) * 100)), ts: used.ts, source: 'transcript' }
      }
    }
    if (!ctx && fromStatusline) ctx = { ...fromStatusline, source: 'statusline' }
    if (!indexes.has(where.projectPath)) indexes.set(where.projectPath, await readHandoverIndex(where.projectPath))
    const index = indexes.get(where.projectPath)
    out.push({
      session,
      project: where.project,
      projectPath: where.projectPath,
      contextPct: ctx?.pct ?? null,
      contextAt: ctx?.ts ?? null,
      contextSource: ctx?.source ?? null,
      handover: index ? parseHandoverIndex(index, session) : null
    })
  }
  return out
}

// ---- PRs and CI (local cache of the engine's GitHub poll) ----------------------------------------

/** `~/.anti-hall/ah-engine/ghrt/state.json`: `repos[<checkout>] = { slug, branch, pr, checks, last_poll_ms }`.
 *  The engine's own poll fills it; this reader never asks GitHub. A checkout with no PR and no checks is left out. */
export function parseGhState(text: string | null): PrInsight[] {
  if (!text) return []
  let root: Obj
  try {
    root = obj(JSON.parse(text))
  } catch {
    return []
  }
  const out: PrInsight[] = []
  for (const r of Object.values(obj(root.repos))) {
    const repo = obj(r)
    const pr = obj(repo.pr)
    const checks = obj(repo.checks)
    const number = num(pr.number)
    const total = num(checks.total) ?? 0
    if (number === null && total === 0) continue
    out.push({
      root: str(repo.root),
      slug: str(repo.slug),
      branch: str(repo.branch),
      prNumber: number,
      prState: str(pr.state) || null,
      prTitle: str(pr.title),
      draft: pr.draft === true,
      ciFailing: arr(checks.failing).filter((x): x is string => typeof x === 'string'),
      ciRunning: num(checks.running) ?? 0,
      ciPassed: num(checks.passed) ?? 0,
      ciTotal: total,
      polledAt: num(repo.last_poll_ms)
    })
  }
  // one row per slug + branch (worktrees of the same branch repeat), open and failing first
  const seen = new Map<string, PrInsight>()
  for (const p of out) {
    const k = `${p.slug}#${p.branch}`
    const prev = seen.get(k)
    if (!prev || (p.polledAt ?? 0) > (prev.polledAt ?? 0)) seen.set(k, p)
  }
  const rank = (p: PrInsight) => (p.ciFailing.length ? 0 : p.prState === 'open' ? 1 : p.ciRunning ? 2 : 3)
  return [...seen.values()].sort((a, b) => rank(a) - rank(b) || (b.polledAt ?? 0) - (a.polledAt ?? 0))
}

export const readGhState = (engineHome: string) => readSmall(join(engineHome, 'ghrt', 'state.json'), 4 * 1024 * 1024)

// ---- machine --------------------------------------------------------------------------------------

/** `~/.anti-hall/ah-engine/procwatch-report.json`, the process watch's last report. */
export function parseProcwatch(text: string | null): Omit<MachineInsight, 'memoryFreePct'> | null {
  if (!text) return null
  let j: Obj
  try {
    j = obj(JSON.parse(text))
  } catch {
    return null
  }
  const volumes = arr(obj(j.disk).volumes).map(obj)
  const orphanRows = arr(obj(j.orphans).listed).map(obj)
  const orphanCount = num(obj(j.orphans).count) ?? orphanRows.length
  return {
    disks: volumes
      .filter((v) => str(v.path))
      .map((v) => ({ path: str(v.path), free: str(v.free), level: str(v.level) || 'ok', pct: Number.isFinite(Number(v.pct)) && v.pct !== '' ? Number(v.pct) : null })),
    orphans: { count: orphanCount, names: orphanRows.map((o) => str(o.name) || str(o.cmd) || str(o.comm)).filter(Boolean).slice(0, 5) },
    leaks: num(obj(j.broker_leaks).count) ?? 0,
    breaches: arr(j.resource)
      .map(obj)
      .map((b) => ({ kind: str(b.kind), name: str(b.name), usage: str(b.usage), limit: str(b.limit), ts: (num(b.ts_s) ?? 0) * 1000 }))
      .filter((b) => b.kind && b.ts > 0)
      .sort((a, b) => b.ts - a.ts)
      .slice(0, 5),
    reportAt: num(j.ts_s) === null ? null : num(j.ts_s)! * 1000
  }
}

/** Free disk of the home volume, when the process watch has not reported. */
export async function homeDisk(path: string = homedir()): Promise<MachineInsight['disks']> {
  try {
    const s = await statfs(path)
    const free = s.bavail * s.bsize
    const total = s.blocks * s.bsize
    return [{ path, free: `${(free / 1e9).toFixed(1)} GB`, level: 'ok', pct: total ? Math.round(((total - free) / total) * 100) : null }]
  } catch {
    return []
  }
}

/** Free memory percent from `sysctl -n kern.memorystatus_level` (macOS): a read, no side effect. */
export function parseMemoryLevel(out: string): number | null {
  const t = out.trim()
  const n = /^\d{1,3}$/.test(t) ? Number(t) : NaN
  return Number.isInteger(n) && n >= 0 && n <= 100 ? n : null
}

export function memoryFreePct(): Promise<number | null> {
  if (process.platform !== 'darwin') return Promise.resolve(null)
  return new Promise((resolve) => {
    execFile('/usr/sbin/sysctl', ['-n', 'kern.memorystatus_level'], { timeout: 3000, windowsHide: true, encoding: 'utf8' }, (error, stdout) => resolve(error ? null : parseMemoryLevel(String(stdout))))
  })
}

// ---- rules ---------------------------------------------------------------------------------------

/** The name a defect's `component` gives a rule: `hooks/git-guard` and `git-guard` both read `git-guard`. */
export function ruleKey(component: string): string {
  return component.trim().toLowerCase().replace(/^hooks\//, '').replace(/\.(js|mjs|sh)$/, '')
}

/** A check name and a defect component name the same rule when they match after dropping `-guard`. */
function sameRule(check: string, component: string): boolean {
  const a = check.toLowerCase().replace(/-guard$/, '')
  const b = ruleKey(component).replace(/-guard$/, '')
  return a === b
}

const MISFIRE_CLASSES = new Set(['guard-false-positive', 'guard-miss'])

/** `query checks --window 1d`: one row per check with its decision outcomes. A check "fired" when it
 *  advised or blocked; allowed and skipped decisions are not firings. Misfires are the defect store's
 *  guard false-positive and guard-miss reports that name the check as their component. */
export function parseChecks(json: unknown, defects: readonly Defect[], limit = 8): RuleInsight {
  const rows = arr(obj(json).rows).map(obj)
  const misfires = defects.filter((d) => MISFIRE_CLASSES.has(d.cls))
  const rules = rows
    .filter((r) => str(r.k) === 'check' && str(r.h))
    .map((r) => {
      const o = obj(r.outcomes)
      const blocked = num(o.block) ?? 0
      const advised = (num(o.advise) ?? 0) + (num(o.warn) ?? 0)
      const name = str(r.h)
      const mine = misfires.filter((d) => d.component && sameRule(name, d.component))
      return { name, kind: str(r.k), fired: blocked + advised, blocked, advised, misfires: mine.length, openMisfires: mine.filter((d) => d.status === 'open').length }
    })
    .filter((r) => r.fired > 0)
    .sort((a, b) => b.fired - a.fired || a.name.localeCompare(b.name))
  return {
    top: rules.slice(0, limit),
    unassigned: misfires.filter((d) => !d.component).length,
    totalFired: rules.reduce((n, r) => n + r.fired, 0)
  }
}
