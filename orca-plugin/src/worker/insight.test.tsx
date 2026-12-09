// The Live tab's readers over real shapes (private data replaced) and over mangled input.
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import assert from 'node:assert/strict'
import { test } from 'orca/testing'
import type { Defect } from '../shared/types.ts'
import { parseChecks, parseContextPct, parseGhState, parseHandoverIndex, parseMemoryLevel, parseProcwatch, parseTranscriptContext, readSessions, ruleKey } from './insight.ts'

const LIVE = join(import.meta.dirname, '..', '..', 'test', 'fixtures', 'live')
const text = (name: string) => readFileSync(join(LIVE, name), 'utf8')

const defect = (over: Partial<Defect>): Defect => ({ fp: 'f', project: 'p', cls: 'guard-false-positive', sev: 'p2', status: 'open', lastSeen: 0, reportedAt: 0, component: '', awaitingRuling: false, ...over })

test('context pct: reads the statusline file, refuses out-of-range and mangled input', () => {
  assert.deepEqual(parseContextPct(text('context-pct.json')), { pct: 51, ts: 1796389657278 })
  assert.equal(parseContextPct('{"pct":140,"ts":1}'), null)
  assert.equal(parseContextPct('{"inferred":true,"ts":1}'), null)
  assert.equal(parseContextPct('not json'), null)
  assert.equal(parseContextPct(null), null)
})

test('handover index: the newest row of the session, by its first eight characters', () => {
  const md = text('handover-index.md')
  const h = parseHandoverIndex(md, 'bbbbbbbb-1111-4222-8333-444444444444')
  assert.equal(h?.date, '2026-12-05')
  assert.equal(h?.seq, 3)
  assert.equal(h?.summary, 'Resumed under a harness id')
  const two = parseHandoverIndex(md.split('\n').slice(0, 7).join('\n'), 'bbbbbbbb-1111-4222-8333-444444444444')
  assert.equal(two?.seq, 2)
  assert.equal(two?.summary, 'Parser shipped · 3 tests green; release pending')
  assert.deepEqual(two?.tags, ['parser', 'release'])
  assert.equal(parseHandoverIndex(md, 'dddddddd-1111-4222-8333-444444444444'), null)
  assert.equal(parseHandoverIndex('', 'bbbbbbbb-1111-4222-8333-444444444444'), null)
})

test('sessions: context and handover per live session; a session with neither is still listed', async () => {
  const home = mkdtempSync(join(tmpdir(), 'ah-orca-insight-'))
  try {
    const project = join(home, 'proj')
    mkdirSync(join(project, '.anti-hall', 'handovers'), { recursive: true })
    writeFileSync(join(project, '.anti-hall', 'handovers', 'INDEX.md'), text('handover-index.md'))
    mkdirSync(join(home, 'context-pct'))
    const a = 'bbbbbbbb-1111-4222-8333-444444444444'
    const b = 'eeeeeeee-1111-4222-8333-444444444444'
    writeFileSync(join(home, 'context-pct', `${a}.json`), text('context-pct.json'))
    const rows = await readSessions(home, new Map([[a, { project: 'proj', projectPath: join(project, 'sub') }], [b, { project: 'proj', projectPath: project }], ['not-a-session', { project: 'x', projectPath: project }]]))
    assert.equal(rows.length, 2)
    assert.equal(rows[0]!.contextPct, 51)
    assert.equal(rows[0]!.handover?.seq, 3, 'the index is found in a parent folder')
    assert.equal(rows[1]!.contextPct, null)
    assert.equal(rows[1]!.handover, null)
  } finally {
    rmSync(home, { recursive: true, force: true })
  }
})

test('gh cache: PRs and CI from the local state, failing first, one row per branch', () => {
  const rows = parseGhState(text('gh-state.json'))
  assert.ok(rows.length >= 2)
  assert.equal(rows[0]!.prNumber, 71)
  assert.deepEqual(rows[0]!.ciFailing, ['unit-tests'])
  assert.equal(rows[0]!.ciRunning, 1)
  assert.equal(parseGhState('{"repos":{"/a":{"pr":null,"checks":{"total":0}}}}').length, 0, 'no PR and no checks: left out')
  assert.deepEqual(parseGhState('nope'), [])
  assert.deepEqual(parseGhState(null), [])
})

test('process watch: disk, orphans, leaks and breaches from the real report shape', () => {
  const m = parseProcwatch(text('procwatch-report.json'))
  assert.ok(m)
  assert.equal(m!.disks[0]!.free, '162.0 GB')
  assert.equal(m!.disks[0]!.pct, 17)
  assert.equal(m!.orphans.count, 0)
  assert.equal(m!.leaks, 0)
  assert.ok(m!.breaches.length > 0 && m!.breaches[0]!.ts >= m!.breaches[m!.breaches.length - 1]!.ts, 'newest first')
  assert.ok(m!.reportAt && m!.reportAt > 1e12)
  assert.equal(parseProcwatch('{'), null)
  assert.equal(parseProcwatch('[]')?.disks.length, 0)
})

test('memory level: a whole percent only', () => {
  assert.equal(parseMemoryLevel('67\n'), 67)
  assert.equal(parseMemoryLevel(''), null)
  assert.equal(parseMemoryLevel('abc'), null)
  assert.equal(parseMemoryLevel('101'), null)
})

test('rules: fired = advised + blocked; misfires join by rule name; unnamed ones counted apart', () => {
  const json = JSON.parse(text('checks.json'))
  const rules = parseChecks(json, [
    defect({ component: 'hooks/task-guard' }),
    defect({ component: 'task-guard', status: 'fixed' }),
    defect({ component: 'tasklist-hygiene', cls: 'guard-miss' }),
    defect({ component: '' }),
    defect({ component: 'task-guard', cls: 'messaging' })
  ])
  assert.equal(rules.top[0]!.name, 'task-guard')
  assert.equal(rules.top[0]!.fired, 1016 + 49)
  assert.equal(rules.top[0]!.blocked, 49)
  assert.equal(rules.top[0]!.misfires, 2)
  assert.equal(rules.top[0]!.openMisfires, 1)
  assert.equal(rules.top.find((r) => r.name === 'tasklist-hygiene')?.misfires, 1)
  assert.equal(rules.unassigned, 1)
  assert.ok(rules.top.every((r) => r.kind === 'check' && r.fired > 0), 'agent and act rows are not rules')
  assert.ok(rules.totalFired >= rules.top.reduce((n, r) => n + r.fired, 0))
  assert.deepEqual(parseChecks(null, []).top, [])
  assert.deepEqual(parseChecks({ rows: 'x' }, []).top, [])
  assert.equal(ruleKey('hooks/git-guard.js'), 'git-guard')
})

test('transcript context: the newest main-thread reply, input + cache read + cache creation', () => {
  const c = parseTranscriptContext(text('transcript-tail.jsonl'))
  assert.equal(c?.tokens, 2 + 349 + 99649, 'the sidechain reply and the cut line are skipped')
  assert.equal(c?.ts, Date.parse('2026-12-05T19:44:27.566Z'))
  assert.equal(parseTranscriptContext(''), null)
  assert.equal(parseTranscriptContext('{"type":"assistant","message":{"usage":{}}}'), null)
})

test('sessions: a stale or missing statusline reading falls back to the transcript estimate over the right window', async () => {
  const home = mkdtempSync(join(tmpdir(), 'ah-orca-insight-'))
  try {
    const id = 'bbbbbbbb-1111-4222-8333-444444444444'
    const t = join(home, 'transcript.jsonl')
    writeFileSync(t, text('transcript-tail.jsonl'))
    mkdirSync(join(home, 'context-pct'))
    const live = new Map([[id, { project: 'proj', projectPath: home, transcript: t }]])
    const now = Date.parse('2026-12-05T19:45:00.000Z')
    // no 1M marker: a 200k window, 100k tokens
    assert.deepEqual((await readSessions(home, live, now))[0]!.contextPct, 50)
    assert.equal((await readSessions(home, live, now))[0]!.contextSource, 'transcript')
    // a reply past 200k tokens proves the 1M window
    const big = join(home, 'big.jsonl')
    writeFileSync(big, '{"type":"assistant","timestamp":"2026-12-05T19:44:00.000Z","message":{"usage":{"input_tokens":2,"cache_read_input_tokens":400000}}}\n')
    assert.equal((await readSessions(home, new Map([[id, { project: 'proj', projectPath: home, transcript: big }]]), now))[0]!.contextPct, 40)
    // the engine inferred a 1M window
    writeFileSync(join(home, 'context-pct', `${id}.inferred-1m.json`), '{"inferred":true,"ts":1}')
    assert.equal((await readSessions(home, live, now))[0]!.contextPct, 10)
    // a fresh statusline file wins
    writeFileSync(join(home, 'context-pct', `${id}.json`), JSON.stringify({ pct: 33, usedTokens: null, maxTokens: 1000000, ts: now - 60_000 }))
    const fresh = (await readSessions(home, live, now))[0]!
    assert.deepEqual([fresh.contextPct, fresh.contextSource], [33, 'statusline'])
    // an old statusline file and no transcript: the old reading is shown, dated
    const old = (await readSessions(home, new Map([[id, { project: 'proj', projectPath: home }]]), now + 3 * 3_600_000))[0]!
    assert.deepEqual([old.contextPct, old.contextSource], [33, 'statusline'])
  } finally {
    rmSync(home, { recursive: true, force: true })
  }
})
