// Parsing of the engine's output and files, against invented fixtures shaped like the real ones.
import { readFileSync } from 'node:fs'
import assert from 'node:assert/strict'
import { test } from 'orca/testing'
import {
  blockReason,
  blocksHasMore,
  cleanVersion,
  compareVersions,
  ownerActionable,
  inboxCapped,
  parseAfk,
  parseMail,
  senderLabel,
  parseInstalledClient,
  parseUpdate,
  buildInbox,
  cardState,
  engineHealth,
  healthHeadline,
  healthTone,
  hourStrip,
  mergeSettings,
  parseAgents,
  parseBlocks,
  parseDefectFile,
  parseDefects,
  parseDogfood,
  parseGrants,
  parseHeartbeats,
  parseHolds,
  parseLogErrors,
  parseMeshUnread,
  classifyMeshBoxes,
  splitOwnerMail,
  isAuditNote,
  emptyRoster,
  type Roster,
  parseRefusals,
  parseSettingsRegistry,
  parseStatus,
  parseTaskSnapshot,
  parseUserSettings,
  parseVersion,
  snapshotSession,
  splitLogLine
} from './parse.ts'

const fixture = (name: string) => readFileSync(new URL(`../../test/fixtures/${name}`, import.meta.url), 'utf8')
const json = (name: string) => JSON.parse(fixture(name))

test('version and status', () => {
  assert.equal(parseVersion({ version: '0.9.1+abc', compat: {} }), '0.9.1+abc')
  assert.equal(parseVersion({}), null)
  const s = parseStatus(json('status.json'))
  assert.equal(s.version, '0.9.1+abc1234')
  assert.equal(s.running, true)
  assert.equal(s.inStep, true)
  assert.equal(s.breakerOpen, false)
  assert.equal(s.crashloop, false)
  assert.equal(s.diagnostics.memMb, 100)
  assert.equal(s.diagnostics.hookP50Ms, 12.4)
  assert.equal(s.diagnostics.hookP95Ms, 61)
  assert.equal(s.diagnostics.blocksTotal, 120)
  assert.equal(engineHealth(s, true), 'ok')
  assert.equal(healthTone('ok'), 'ok')
})

test('health: missing, down, degraded', () => {
  const s = parseStatus(json('status.json'))
  assert.equal(engineHealth(null, false), 'missing')
  assert.equal(engineHealth(null, true), 'down')
  assert.equal(engineHealth({ ...s, breakerOpen: true }, true), 'down')
  assert.equal(engineHealth({ ...s, breached: ['mem'] }, true), 'degraded')
  assert.equal(engineHealth({ ...s, inStep: false }, true), 'degraded')
  assert.equal(healthTone('degraded'), 'warn')
  assert.equal(healthTone('down'), 'bad')
  // a status document missing every field never throws
  const empty = parseStatus({})
  assert.equal(empty.version, null)
  assert.deepEqual(empty.breached, [])
})

test('agents: one card per Primary with its children', () => {
  const { cards, totals } = parseAgents(json('agents.json'))
  assert.equal(cards.length, 2)
  // a working card ranks above an idle one
  const [shop, docs] = cards
  assert.equal(shop!.project, 'shop-api')
  assert.equal(shop!.role, 'Primary')
  assert.equal(shop!.card, 'working')
  assert.deepEqual(
    shop!.children.map((c) => [c.label, c.state]),
    [
      ['Fix the cart total', 'running'],
      ['Map the code paths', 'done']
    ]
  )
  assert.equal(shop!.earlierChildren, 1)
  assert.match(shop!.outcome, /2 commits/)
  // waiting on the owner after a finished turn: an engine flag alone is not "stuck"
  assert.equal(docs!.card, 'idle')
  assert.deepEqual(docs!.flags, ['watcher_missing'])
  assert.deepEqual(totals, { listed: 5, live: 3 })
  assert.deepEqual(parseAgents({}), { cards: [], totals: null, capped: false, transcripts: new Map() })
})

test('health headline says what is true when the engine does not answer', () => {
  assert.equal(healthHeadline('down', null), 'Engine not answering')
  assert.equal(healthHeadline('down', { ...parseStatus({ running: false }) }), 'Engine not running')
})

test('stuck needs silence past the threshold, open work, and not idle or waiting', () => {
  const base = { state: 'running' as const, hostState: 'busy', ageS: 51, turnEnded: false, liveChildren: 0, stuckAfterS: 1200 }
  assert.equal(cardState(base), 'working', '51 s of silence is not stuck')
  assert.equal(cardState({ ...base, ageS: 1200 }), 'working', 'the threshold itself is not past it')
  assert.equal(cardState({ ...base, ageS: 1201 }), 'stuck')
  assert.equal(cardState({ ...base, ageS: 1201, stuckAfterS: 3600 }), 'working', 'the threshold is a parameter')
  assert.equal(cardState({ ...base, ageS: 5000, state: 'waiting', hostState: 'idle' }), 'idle', 'waiting on the owner')
  assert.equal(cardState({ ...base, ageS: 5000, state: 'idle', hostState: 'idle', liveChildren: 2 }), 'idle')
  assert.equal(cardState({ ...base, ageS: 5000, turnEnded: true }), 'working', 'a finished turn is quiet by design')
  assert.equal(cardState({ ...base, ageS: 5000, state: 'unknown', hostState: 'idle', liveChildren: 0 }), 'idle', 'no open work')
  assert.equal(cardState({ ...base, ageS: null }), 'working', 'unknown age is never stuck')
  const doc = { rows: [{ agent: 'a', kind: 'main', role: 'primary', state: 'running', host_state: 'busy', project: '/w/p', last_output_s: 51, flags: [{ signal: 'watcher_missing' }], children: [] }] }
  assert.equal(parseAgents(doc).cards[0]!.card, 'working', 'a flag with 51 s of silence (the live bug) is working')
  assert.equal(parseAgents(doc, { stuckAfterS: 30 }).cards[0]!.card, 'stuck')
  assert.equal(parseAgents(doc).cards[0]!.projectPath, '/w/p')
})

test('heartbeats come from harness workspaces only', () => {
  const beats = parseHeartbeats(json('agents.json'))
  assert.deepEqual(beats, [{ id: 'ws-hash-1', project: 'shop-api', state: 'running', hostState: 'busy', lastOutputS: 12 }])
})

test('guard blocks: newest first, reason trimmed to its first line', () => {
  const blocks = parseBlocks(json('guard_blocks.json'))
  assert.equal(blocks.length, 3)
  assert.equal(blocks[0]!.guard, 'claim-evidence-guard')
  assert.equal(blocks[1]!.reason, 'force push is blocked.')
  assert.equal(blocks[1]!.repeat, 2)
  assert.equal(blockReason('This was blocked 3 times in 10 min: x\n⛔ real one'), 'real one')
  const strip = hourStrip(blocks, 1700000300000 + 1000)
  assert.equal(strip.length, 24)
  assert.equal(strip[23], 2)
  assert.equal(strip[21], 1)
})

test('engine log: holds, grants, errors', () => {
  const log = fixture('engine.log')
  assert.deepEqual(splitLogLine('not a log line'), null)
  const holds = parseHolds(log, 1700000000000)
  assert.deepEqual(holds, [{ ts: 1700000100000, event: 'PreToolUse', what: 'script:deploy' }])
  const grants = parseGrants(log)
  assert.equal(grants.length, 2)
  assert.equal(grants[0]!.code, 'used')
  assert.deepEqual(grants[0]!.call, ['workspace', 'archive', '--id', 'ws-1'])
  assert.equal(grants[0]!.folder, 'shop-api')
  assert.equal(grants[1]!.session, 's-1')
  const errors = parseLogErrors(log)
  assert.deepEqual(
    errors.map((e) => e.kind),
    ['client_fail']
  )
})

test('owner-force refusals come from the counters', () => {
  assert.deepEqual(parseRefusals(json('metrics.json')), [
    { reason: 'notice_turn', count: 7 },
    { reason: 'child', count: 3 }
  ])
  assert.deepEqual(parseRefusals({}), [])
})

test('mesh unread keeps broadcast apart and sorts what needs you first', () => {
  const { boxes, broadcastUnread } = parseMeshUnread(json('mesh_unread.json'), new Map([['admin', 'owner mailbox']]))
  assert.equal(broadcastUnread, 40)
  assert.equal(boxes[0]!.id, 'admin')
  assert.equal(boxes[0]!.label, 'owner mailbox')
  assert.equal(boxes[1]!.unread, 3)
  assert.equal(boxes[1]!.label, '44444444')
  assert.deepEqual(parseMeshUnread({}), { boxes: [], broadcastUnread: 0 })
})

test('settings from the registry file and the settings file', () => {
  const registry = parseSettingsRegistry(fixture('settings_cli.toml'))
  assert.deepEqual(
    registry.map((r) => `${r.section}.${r.key}`),
    ['autoHandover.pct', 'nudges.enabled', 'guards.mergeGate', 'jev.allowKey']
  )
  const merged = mergeSettings(registry, parseUserSettings(fixture('settings.json')))
  const by = new Map(merged.map((s) => [s.key, s]))
  assert.equal(by.get('autoHandover.pct')!.value, 90)
  assert.equal(by.get('autoHandover.pct')!.defaultValue, 93)
  assert.equal(by.get('autoHandover.pct')!.source, 'file')
  assert.equal(by.get('nudges.enabled')!.value, true)
  assert.equal(by.get('nudges.enabled')!.source, 'default')
  assert.equal(by.get('guards.mergeGate')!.safety, true)
  assert.equal(by.get('jev.allowKey')!.safety, true, 'locked keys are safety switches')
  assert.equal(by.get('nudges.enabled')!.safety, false)
  assert.equal(by.get('afk.enabled')!.value, false, 'keys only in the file are listed')
  assert.equal(by.has('ignored.x'), false, 'only the items array is read')
  assert.equal(parseUserSettings('not json').size, 0)
})

test('defects from the store files', () => {
  const open = parseDefectFile('7c1e09a4b2d3', fixture('defect.jsonl'))
  assert.equal(open!.status, 'open')
  assert.equal(open!.awaitingRuling, true)
  assert.equal(open!.sev, 'p1')
  assert.equal(open!.component, 'task-guard')
  assert.equal(open!.lastSeen, Date.parse('2026-01-03T10:00:00.000Z'))
  const fixed = parseDefectFile('e41b7d0c9a12', fixture('defect-ruled.jsonl'))
  assert.equal(fixed!.status, 'fixed')
  assert.equal(fixed!.awaitingRuling, false)
  assert.equal(parseDefectFile('x', 'junk'), null)
  assert.equal(parseDefects([{ fp: 'a', text: fixture('defect.jsonl') }, { fp: 'b', text: fixture('defect-ruled.jsonl') }])[0]!.fp, 'b', 'newest activity first: the ruling is newer')
})

test('dogfood reports skip broken lines and keep stable ids', () => {
  const a = parseDogfood(fixture('dogfood.ndjson'))
  const b = parseDogfood(fixture('dogfood.ndjson'))
  assert.equal(a.length, 2)
  assert.equal(a[0]!.check, 'claim-evidence')
  assert.equal(a[0]!.id, b[0]!.id)
})

test('task window: newest variant, in progress first, five at most', () => {
  const w = parseTaskSnapshot(json('task-snapshot.json'), 'shop-api')
  assert.ok(w)
  assert.equal(w!.active.length, 5)
  assert.equal(w!.active[0]!.content, 'Ship it')
  assert.equal(w!.active[1]!.blockedOn, 'waits on 1')
  assert.equal(w!.backlog, 1)
  assert.equal(w!.completed, 1)
  assert.equal(parseTaskSnapshot({ format: 2 }, ''), null)
  assert.equal(snapshotSession('11111111-1111-4111-8111-111111111111-3a88d95c.json'), '11111111-1111-4111-8111-111111111111')
  assert.equal(snapshotSession('11111111-1111-4111-8111-111111111111-3a88d95c.json.flock'), null)
})

const mailRows = [
  { seq: 11, hash: 'mesh:a', sender: 'ah-engine', body: 'owner force minted: x', ts: 1000, needsReply: false, isHeartbeat: false },
  { seq: 12, hash: 'mesh:b', sender: 'primary-d7a18d81', body: 'Can I deploy the hotfix now?\nIt touches billing.', ts: 2000, needsReply: true, isHeartbeat: false },
  { seq: 13, hash: 'mesh:c', sender: 'primary-d7a18d81', body: 'Status: all green', ts: 3000, needsReply: false, isHeartbeat: false },
  { seq: 14, hash: 'mesh:hb', sender: 'ws-1', body: 'beat', ts: 3500, needsReply: false, isHeartbeat: true }
]

test('inbox: holds, mail that asks, defects by severity, new dogfood, done worktrees', () => {
  const defects = parseDefects([{ fp: '7c1e09a4b2d3', text: fixture('defect.jsonl') }, { fp: 'e41b7d0c9a12', text: fixture('defect-ruled.jsonl') }])
  const names = new Map([['d7a18d81-0000', 'harbor']])
  const mail = parseMail(mailRows, 2, '/w/shop', names)
  const items = buildInbox({
    holds: [{ ts: 5, event: 'PreToolUse', what: 'script:deploy' }],
    mail,
    defects,
    dogfood: parseDogfood(fixture('dogfood.ndjson')),
    doneWorktrees: [{ id: 'w1', name: 'search', branch: 'feat/x' }],
    dogfoodSince: Date.parse('2026-01-04T00:00:00Z')
  })
  assert.deepEqual(items.map((i) => i.kind), ['hold', 'consent', 'defect', 'message', 'dogfood', 'done-worktree'])
  assert.equal(items[1]!.title, 'Can I deploy the hotfix now?')
  assert.equal(items[1]!.detail, 'from harbor')
  assert.equal(items[1]!.body, 'Can I deploy the hotfix now?\nIt touches billing.')
  assert.equal(items[1]!.seq, 12)
  assert.equal(items.find((i) => i.kind === 'done-worktree')!.action?.type, 'open')
  assert.ok(items.filter((i) => i.kind !== 'done-worktree').every((i) => i.action === null), 'no copy-command actions')
  assert.ok(new Set(items.map((i) => i.id)).size === items.length, 'ids are unique')
})

test('mail: newest unread only, heartbeats skipped, senders named for people', () => {
  const names = new Map([['d7a18d81-0000', 'harbor']])
  const mail = parseMail(mailRows, 2, '/w/shop', names)
  assert.deepEqual(mail.map((m) => [m.seq, m.unread]), [[13, true], [12, true], [11, false]])
  assert.equal(mail[1]!.sender, 'harbor')
  assert.equal(mail[2]!.sender, 'the anti-hall engine')
  assert.equal(senderLabel('primary-ffffffff', names), 'a primary')
  assert.equal(senderLabel('whoever', names), 'an agent')
  assert.equal(senderLabel('admin', names), 'you')
  assert.deepEqual(parseMail(null, 5, '/w', names), [])
})

test('owner-actionable keeps only mail that asks the owner something', () => {
  const items = buildInbox({
    holds: [{ ts: 5, event: 'PreToolUse', what: 'script:deploy' }],
    mail: parseMail(mailRows, 3, '/w/shop', new Map()),
    defects: parseDefects([{ fp: '7c1e09a4b2d3', text: fixture('defect.jsonl') }]),
    dogfood: parseDogfood(fixture('dogfood.ndjson')),
    doneWorktrees: [{ id: 'w1', name: 'search', branch: null }],
    dogfoodSince: 0
  })
  assert.ok(items.length > 3, 'the full inbox holds every category')
  const mine = ownerActionable(items)
  assert.deepEqual(mine.map((i) => i.kind), ['consent'])
  assert.equal(mine[0]!.projectPath, '/w/shop')
  assert.equal(ownerActionable([]).length, 0)
})

test('versions: compare, clean, installed client and the update cache', () => {
  assert.equal(compareVersions('v0.311.0', '0.310.0'), 1)
  assert.equal(compareVersions('0.310.0', '0.310.0+abc'), 0)
  assert.equal(compareVersions('0.9.0', '0.10.0'), -1)
  assert.equal(compareVersions('x', '1.0.0'), null)
  assert.equal(cleanVersion('0.3.46+efe631e3'), '0.3.46')
  assert.equal(cleanVersion('v0.310.0'), '0.310.0')
  assert.equal(cleanVersion(null), null)
  const installed = JSON.stringify({ plugins: { 'other@x': [{ version: '9.9.9' }], 'anti-hall@anti-hall-engine-live': [{ version: '0.300.1' }] } })
  assert.equal(parseInstalledClient(installed), '0.300.1')
  assert.equal(parseInstalledClient('not json'), null)
  assert.equal(parseInstalledClient(null), null)
})

test('update available only from a local record, never guessed', () => {
  const cache = JSON.stringify({ latest: 'v0.311.0', checkedAt: 1700000000000 })
  assert.deepEqual(parseUpdate(cache, '0.310.0'), { engine: null, client: '0.311.0', checkedAt: 1700000000000 })
  assert.equal(parseUpdate(cache, '0.311.0').client, null, 'already current')
  assert.equal(parseUpdate(cache, '0.312.0').client, null, 'ahead of the cache')
  assert.equal(parseUpdate(cache, null).client, null, 'unknown client version: no claim')
  assert.deepEqual(parseUpdate(null, '0.310.0'), { engine: null, client: null, checkedAt: null })
  assert.deepEqual(parseUpdate('{broken', '0.310.0'), { engine: null, client: null, checkedAt: null })
  assert.equal(parseUpdate(cache, '0.310.0').engine, null, 'no local record of a newer engine')
  assert.equal(parseUpdate(null, '0.310.0', '0.3.47', '0.3.46').engine, '0.3.47')
  assert.equal(parseUpdate(null, '0.310.0', '0.3.46', '0.3.46').engine, null)
})

test('AFK state from the engine state file', () => {
  assert.deepEqual(parseAfk('{"on":true,"since":5}'), { on: true, since: 5 })
  assert.deepEqual(parseAfk('{"counted":true,"on":false,"since":1}'), { on: false, since: 1 })
  assert.deepEqual(parseAfk(null), { on: null, since: null })
  assert.deepEqual(parseAfk('nope'), { on: null, since: null })
})

test('guard blocks: has_more marks a capped page', () => {
  assert.equal(blocksHasMore({ rows: [], has_more: true }), true)
  assert.equal(blocksHasMore({ rows: [], has_more: false }), false)
  assert.equal(blocksHasMore(null), false)
})

test('inbox and list caps: partial flags say when a count is a floor', () => {
  const many = Array.from({ length: 12 }, (_, i) => ({ ts: i, event: 'e', what: `w${i}` }))
  const base = { holds: [], mail: [], defects: [], dogfood: [], doneWorktrees: [], dogfoodSince: 0 }
  assert.equal(inboxCapped(base), false)
  assert.equal(inboxCapped({ ...base, holds: many }), true)
  assert.equal(parseAgents({ rows: [], has_more: true }).capped, true)
  assert.equal(parseAgents({ rows: [], meta: { summary: { listed: 250 } } }).capped, true)
  assert.equal(parseAgents({ rows: [], meta: { summary: { listed: 0 } } }).capped, false)
})

// ---- mesh roster: titles, folding, reply owed ----------------------------------------------------

const NOW = 1_800_000_000_000
const DAY = 86_400_000
// A roster as classifyMeshBoxes takes it (the worker passes an empty one: no read-only roster source).
const entry = (title: string, archived: boolean) => ({ title, archived })
const ROSTER: Roster = {
  byId: new Map([
    ['live-ws', entry('Fix the cart rounding', false)],
    ['gone-ws', entry('Old retry lane', true)],
    ['hint-ws', entry('Hinted lane', true)]
  ]),
  byMeshId: new Map([
    ['primary-aaaaaaaa', entry('Fix the cart rounding', false)],
    ['primary-bbbbbbbb', entry('Old retry lane', true)],
    ['primary-cccccccc', entry('Hinted lane', true)]
  ])
}
const mbox = (id: string, needsReply: number, ageDays: number) => ({ id, label: id, unread: 2, count: 4, needsReply, lastTs: NOW - ageDays * DAY, lastSender: null, title: null, live: false, ended: null as null })

test('a live box shows its workspace title, first, with reply owed kept', () => {
  const [first] = classifyMeshBoxes([mbox('gone-ws', 1, 1), mbox('live-ws', 1, 1)], ROSTER, NOW, 14)
  assert.equal(first!.id, 'live-ws')
  assert.equal(first!.label, 'Fix the cart rounding')
  assert.equal(first!.live, true)
  assert.equal(first!.ended, null)
  assert.equal(first!.needsReply, 1)
})

test('an archived box is folded and is never live, so no reply is owed', () => {
  const out = classifyMeshBoxes([mbox('gone-ws', 2, 1), mbox('hint-ws', 1, 1), mbox('primary-bbbbbbbb', 1, 1)], ROSTER, NOW, 14)
  for (const b of out) {
    assert.equal(b.ended, 'archived', b.id)
    assert.equal(b.live, false, b.id)
  }
  assert.equal(out.find((b) => b.id === 'gone-ws')!.label, 'Old retry lane')
})

test('a box whose last message is older than the stale days folds; a recent unknown box stays, not live', () => {
  const out = classifyMeshBoxes([mbox('live-ws', 0, 15), mbox('mystery', 1, 2)], ROSTER, NOW, 14)
  const stale = out.find((b) => b.id === 'live-ws')!
  assert.equal(stale.ended, 'stale')
  assert.equal(stale.live, false)
  const unknown = out.find((b) => b.id === 'mystery')!
  assert.equal(unknown.ended, null)
  assert.equal(unknown.live, false)
  assert.equal(classifyMeshBoxes([mbox('live-ws', 0, 15)], ROSTER, NOW, 30)[0]!.ended, null, 'the cutoff follows the setting')
  assert.equal(classifyMeshBoxes([mbox('live-ws', 0, 2)], emptyRoster(), NOW, 14)[0]!.label, 'live-ws')
})

test('the owner mailbox counts what needs the person apart from audit notes', () => {
  const mail = (body: string, needsReply: boolean, unread = true) => ({ projectPath: '/p', seq: 1, hash: body, sender: 'x', body, ts: 1, needsReply, unread })
  assert.equal(isAuditNote('owner force minted: settings set x'), true)
  assert.equal(isAuditNote('owner force used: update'), true)
  assert.equal(isAuditNote('Can I deploy?'), false)
  const o = splitOwnerMail(4, [mail('owner force minted: a', false), mail('owner force used: b', true), mail('Can I deploy?', true), mail('FYI', false), mail('old ask', true, false)])
  assert.deepEqual(o, { unread: 4, needsYou: 1, notes: 2 })
})
