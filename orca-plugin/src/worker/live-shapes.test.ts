// The worker's snapshot and pulse over the engine's real output shapes (captured from a live engine,
// private data replaced) and over mangled shapes: no shape may throw or blank the panel.
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import assert from 'node:assert/strict'
import { test } from 'orca/testing'
import { interpret, interpretLines, type EngineCall, type Runner } from './engine.ts'
import { buildPulse, buildSnapshot } from './snapshot.ts'
import { agentTokens, parseAgentBudget, parseOutcomes, parseTaskStore } from './parse.ts'

const LIVE = join(import.meta.dirname, '..', '..', 'test', 'fixtures', 'live')
const text = (name: string) => readFileSync(join(LIVE, name), 'utf8')
const json = (name: string) => JSON.parse(text(name)) as unknown

const FILES: Record<string, string> = {
  version: 'version.json',
  status: 'status.json',
  agents: 'agents.json',
  blocks: 'guard_blocks.json',
  metrics: 'metrics.json',
  meshUnread: 'mesh_unread.json',
  meshRoster: 'mesh_roster.json',
  outcomes: 'outcomes.json',
  checks: 'checks.json'
}

/** A runner answering each call from the fixtures, through the real interpreters. */
function fixtureRunner(override: (call: EngineCall) => unknown | undefined = () => undefined): Runner {
  return async (call) => {
    const forced = override(call)
    if (forced !== undefined) {
      const answer = call.kind === 'mailRead' ? interpretLines(String(forced), '', 0) : interpret(typeof forced === 'string' ? forced : JSON.stringify(forced), '', 0)
      return { ...answer, ms: 0 }
    }
    if (call.kind === 'mailRead') return { ...interpretLines(text('mail.ndjson'), '', 0), ms: 0 }
    if (call.kind === 'read' && FILES[call.verb]) return { ...interpret(text(FILES[call.verb]!), '', 0), ms: 0 }
    return { ok: false, state: 'unavailable', message: 'not in the fixtures', ms: 0 }
  }
}

/** Never the real home: an empty folder stands in for ~/.anti-hall. */
function withHome<T>(fn: (home: string) => Promise<T>): Promise<T> {
  const home = mkdtempSync(join(tmpdir(), 'ah-orca-live-'))
  return fn(home).finally(() => rmSync(home, { recursive: true, force: true }))
}

const deps = (home: string, run: Runner) => ({
  run,
  enginePath: join(home, 'ah-engine', 'bin', 'ah-engine'),
  engineHome: join(home, 'ah-engine'),
  antiHallHome: home,
  exists: true,
  now: 1796497345946,
  holdWindowMin: 60,
  meshFolders: ['/home/user/projects/project-1'],
  doneWorktrees: []
})

test('live engine shapes build a full snapshot and pulse', async () => {
  await withHome(async (home) => {
    const snap = await buildSnapshot(deps(home, fixtureRunner()))
    assert.equal(snap.engine.version, '0.3.47+3505c0b6')
    assert.deepEqual(snap.engine.breached, ['mem'])
    assert.ok(snap.cards.length >= 2, 'one card per Primary')
    const card = snap.cards.find((c) => c.children.length > 0)
    assert.ok(card, 'children attach to their Primary by the parent id')
    assert.ok(snap.guards.blocks.length > 0)
    assert.ok(snap.ownerForce.refusalsTotal > 0)
    // anti-hallucination today: decisions by outcome, from `query outcomes --window 1d`
    assert.equal(snap.ah.blocked, 453)
    assert.equal(snap.ah.passed, 477006)
    assert.equal(snap.ah.warned, 4848)
    // checks is the sum of every outcome, so the parts add up
    assert.equal(snap.ah.checks, (snap.ah.passed ?? 0) + (snap.ah.warned ?? 0) + (snap.ah.blocked ?? 0) + (snap.ah.skipped ?? 0) + (snap.ah.failed ?? 0))
    assert.equal(snap.ah.skipped, 5745)
    assert.equal(snap.ah.failed, 229)
    assert.equal(snap.ah.claimsFlagged, 4412)
    assert.equal(snap.ah.since, 20792 * 86_400_000)
    assert.ok(snap.cards.every((c) => typeof c.tokens === 'number'), 'every live card carries its token spend')
    assert.equal(snap.sources.filter((s) => s.state === 'error').length, 0, JSON.stringify(snap.sources))
    // the Live tab: rules from the checks verb; the local files are absent in this empty home, so each is null or empty and alone
    assert.ok((snap.insight?.rules?.top.length ?? 0) > 0)
    assert.equal(snap.insight?.prs, null, 'no local GitHub cache: not available, not an empty list')
    assert.ok(Array.isArray(snap.insight?.sessions))
    const pulse = await buildPulse({ ...deps(home, fixtureRunner()), readIds: new Set() })
    assert.equal(pulse.version, '0.3.47+3505c0b6')
  })
})

test('the Live tab reads the engine folder: process watch, GitHub cache, context and handovers', async () => {
  await withHome(async (home) => {
    mkdirSync(join(home, 'ah-engine', 'ghrt'), { recursive: true })
    writeFileSync(join(home, 'ah-engine', 'procwatch-report.json'), text('procwatch-report.json'))
    writeFileSync(join(home, 'ah-engine', 'ghrt', 'state.json'), text('gh-state.json'))
    const snap = await buildSnapshot(deps(home, fixtureRunner()))
    assert.equal(snap.insight?.machine?.disks[0]?.free, '162.0 GB')
    assert.ok((snap.insight?.prs?.length ?? 0) > 0)
    assert.equal(snap.sources.filter((s) => s.state === 'error').length, 0, JSON.stringify(snap.sources))
    // a corrupt cache and a corrupt report leave those parts empty and the rest intact
    writeFileSync(join(home, 'ah-engine', 'procwatch-report.json'), '{ nope')
    writeFileSync(join(home, 'ah-engine', 'ghrt', 'state.json'), '\u0000')
    const broken = await buildSnapshot(deps(home, fixtureRunner()))
    assert.equal(broken.mode, 'live')
    assert.deepEqual(broken.insight?.prs, [])
    assert.ok((broken.insight?.rules?.top.length ?? 0) > 0)
  })
})

const MANGLED: unknown[] = [{}, [], null, 'text', 42, { rows: {} }, { rows: [null, 1, 'x'] }, { metrics: { counters: {} } }, { budget: [], summary: 'x', health: [] }, { error: 'boom' }]

test('mangled shapes from every verb never throw', async () => {
  await withHome(async (home) => {
    for (const shape of MANGLED) {
      for (const verb of Object.keys(FILES)) {
        const run = fixtureRunner((call) => (call.kind === 'read' && call.verb === verb ? shape : undefined))
        const snap = await buildSnapshot(deps(home, run))
        assert.equal(snap.mode, 'live', `${verb} as ${JSON.stringify(shape)}`)
        await buildPulse({ ...deps(home, run), readIds: new Set() })
      }
      // the mailbox reader: a non-row line, an error row, an empty answer
      for (const mail of ['{"error":"no"}', '', 'not json\n', '[1,2]']) {
        const run = fixtureRunner((call) => (call.kind === 'mailRead' ? mail : undefined))
        await buildSnapshot(deps(home, run))
        await buildPulse({ ...deps(home, run), readIds: new Set() })
      }
    }
  })
})

test('a mesh unread answer shaped as an object (an older engine) reads as no mail', async () => {
  await withHome(async (home) => {
    const run = fixtureRunner((call) => (call.kind === 'read' && call.verb === 'meshUnread' ? { admin: { unread: 3 } } : undefined))
    const pulse = await buildPulse({ ...deps(home, run), readIds: new Set() })
    assert.equal(pulse.needsYou, 0)
    assert.equal(pulse.health === 'ok' || pulse.health === 'down', true)
  })
})

test('the live fixtures carry no private data', () => {
  for (const name of [...Object.values(FILES), 'mail.ndjson', 'procwatch-report.json', 'gh-state.json', 'context-pct.json', 'handover-index.md']) {
    assert.doesNotMatch(text(name), /\/Users\/|\/home\/(?!user\/)/, name)
  }
  assert.ok(Array.isArray(json('mesh_unread.json')), 'mesh unread is a top-level array')
})

test('outcomes without meta still count by row; a missing answer is all null', () => {
  const rows = parseOutcomes({ rows: [{ name: 'block', value: 2 }, { name: 'allow', value: 8 }] })
  assert.deepEqual([rows.checks, rows.blocked, rows.passed, rows.warned, rows.since], [10, 2, 8, 0, null])
  assert.deepEqual(parseOutcomes(null), { since: null, checks: null, blocked: null, warned: null, passed: null, skipped: null, failed: null, claimsFlagged: null })
})

test('the agent budget and cache weight come from the engine config text', () => {
  const nudge = '[agent_nudge.other]\nvalue = { budget_tokens = 5 }\n[agent_nudge.runtime]\nvalue = { budget_tokens = 1000000, block_tier = "block" }\n'
  const tracker = '[agent_tracker.limits]\nvalue = { waste_min_tokens = 600000, cache_read_pct = 10, x = 1 }\n'
  assert.deepEqual(parseAgentBudget(nudge, tracker), { tokens: 1_000_000, cacheReadPct: 10 })
  assert.deepEqual(parseAgentBudget(null, 'nothing'), { tokens: null, cacheReadPct: null })
  assert.equal(agentTokens({ tokens_in: 100, tokens_out: 900, cache_write: 1000, cache_read: 10_000 }, 10), 3000)
  assert.equal(agentTokens({}, 10), null)
})

test('a project task store gives done of done + window + blocked + backlog, dropped left out', () => {
  const states = { done: 25, window: 3, blocked: 25, dropped: 18 }
  const tasks = Object.entries(states).flatMap(([state, n]) => Array.from({ length: n }, (_, i) => ({ n: i + 1, p: state === 'window' ? 2 - Math.min(i, 2) : 2, title: `${state} ${i}`, state })))
  const plan = parseTaskStore({ format: 1, session: 's', tasks }, '/home/user/projects/p', 5)
  assert.deepEqual({ done: plan!.done, total: plan!.total, window: plan!.window, blocked: plan!.blocked, backlog: plan!.backlog }, { done: 25, total: 53, window: 3, blocked: 25, backlog: 0 })
  assert.equal(plan!.next, 'window 2', 'the highest-priority window task is next')
  assert.equal(parseTaskStore({ format: 2, tasks }, '/x', 0), null)
  assert.equal(parseTaskStore({ format: 1, tasks: [{ state: 'dropped' }] }, '/x', 0), null)
  assert.equal(parseTaskStore('nope', '/x', 0), null)
})

test('the mesh view names live boxes, folds an archived one and owes no reply there', async () => {
  await withHome(async (home) => {
    const now = 1796497345946
    const box = (id: string, unread: number, needsReply: number, ageDays: number) => ({ id, count: 5, unread, needsReply, last: { sender: 'primary-x', ts: now - ageDays * 86_400_000 } })
    const unread = [
      box('admin', 3, 0, 0),
      box('11111111-1111-4111-8111-111111111111', 2, 1, 1),
      box('22222222-2222-4222-8222-222222222222', 4, 2, 2),
      box('33333333-3333-4333-8333-333333333333', 1, 0, 30)
    ]
    const run = fixtureRunner((call) => (call.kind === 'read' && call.verb === 'meshUnread' ? unread : undefined))
    const snap = await buildSnapshot({ ...deps(home, run), now })
    const p = snap.mesh.projects[0]!
    const live = p.boxes.find((b) => b.id.startsWith('11111111'))!
    assert.equal(live.title, 'Fix the checkout rounding bug in the cart totals and tax lines')
    assert.equal(live.live, true)
    assert.equal(live.ended, null)
    assert.equal(live.needsReply, 1)
    const archived = p.boxes.find((b) => b.id.startsWith('22222222'))!
    assert.equal(archived.ended, 'archived')
    assert.equal(archived.live, false)
    assert.equal(p.boxes.find((b) => b.id.startsWith('33333333'))!.ended, 'stale')
    assert.equal(p.boxes[0]!.id, live.id, 'live boxes come first')
    assert.ok(!p.boxes.some((b) => b.id === 'admin'), 'the owner mailbox is not a box row')
    assert.equal(p.owner?.unread, 3)
  })
})
