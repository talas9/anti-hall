// The worker over Orca's mock host: sample data, the status bar item and the read-only contract.
// The engine is never started: every test passes a fake runner.
import assert from 'node:assert/strict'
import { join } from 'node:path'
import { mockHost, mountWorker, test } from 'orca/testing'
import type { Runner } from './engine.ts'
import * as main from './index.ts'
import { statusBarItem } from './index.ts'

// Never the real engine or home: a path that does not exist, and a runner that counts calls.
const NO_ENGINE = '/nonexistent/anti-hall-test/ah-engine/bin/ah-engine'
const fakeRunner = (): { run: Runner; calls: () => number } => {
  let n = 0
  return {
    run: async () => {
      n += 1
      return { ok: true, json: {}, ms: 0 }
    },
    calls: () => n
  }
}
const withRunner = (run: Runner) => ({ default: (orca: never) => main.default(orca, { makeRun: () => run }), deactivate: main.deactivate }) as never

test('sample data answers the panel without touching the engine', async () => {
  const fake = fakeRunner()
  const host = mockHost({ settings: { demo: true, enginePath: NO_ENGINE } })
  const worker = await mountWorker(withRunner(fake.run), { host })
  const snap = (await worker.request('snapshot.get', { fresh: true })) as { mode: string; inbox: unknown[]; cards: unknown[] }
  assert.equal(snap.mode, 'demo')
  assert.ok(snap.inbox.length > 0)
  assert.ok(snap.cards.length > 0)
  assert.equal(fake.calls(), 0)
  assert.deepEqual(worker.refusals, [])
  await worker.deactivate()
})

test('read-only: the worker answers no write, update, AFK or mailbox-ack request', async () => {
  const fake = fakeRunner()
  const host = mockHost({ settings: { demo: false, enginePath: NO_ENGINE } })
  const worker = await mountWorker(withRunner(fake.run), { host })
  const before = fake.calls()
  for (const [name, input] of [
    ['setting.write', { key: 'nudges.enabled', value: 'false' }],
    ['update.run', { action: 'now', confirmed: true }],
    ['update.check', undefined],
    ['afk.set', { on: true }],
    ['mail.ack', { projectPath: '/x', through: 7 }]
  ] as const) {
    await assert.rejects(worker.request(name as never, input as never), `${name} must have no handler`)
  }
  assert.equal(fake.calls(), before, 'no engine call for a write request')
  await worker.deactivate()
})

test('worktree.open opens only a string workspace id', async () => {
  const host = mockHost({ settings: { demo: true, enginePath: NO_ENGINE } })
  const worker = await mountWorker(withRunner(fakeRunner().run), { host })
  for (const bad of [undefined, 7, '', 'a\nb', { id: 'x' }]) {
    assert.deepEqual(await worker.request('worktree.open', { workspaceId: bad } as never), { opened: false }, `${JSON.stringify(bad)} is refused`)
  }
  await worker.deactivate()
})

test('a snapshot asked for twice at once is built once', async () => {
  let calls = 0
  const run: Runner = async () => {
    calls += 1
    await new Promise((r) => setTimeout(r, 5))
    return { ok: true, json: {}, ms: 0 }
  }
  // An executable that exists (this node) stands in for the engine; the fake runner never starts it.
  // HOME is a temp folder for the test, so no file of the real home is read.
  const { mkdtempSync, rmSync } = await import('node:fs')
  const { tmpdir } = await import('node:os')
  const home = mkdtempSync(join(tmpdir(), 'ah-orca-index-'))
  const saved = process.env.HOME
  process.env.HOME = home
  try {
    const host = mockHost({ settings: { demo: false, enginePath: process.execPath } })
    const worker = await mountWorker(withRunner(run), { host })
    await new Promise((r) => setTimeout(r, 100))
    calls = 0
    await worker.request('snapshot.get', { fresh: true })
    const single = calls
    assert.ok(single > 0, 'a snapshot reads the engine')
    calls = 0
    await Promise.all([worker.request('snapshot.get', { fresh: true }), worker.request('snapshot.get', { fresh: true })])
    assert.equal(calls, single, 'two concurrent requests cost one snapshot')
    await worker.deactivate()
  } finally {
    process.env.HOME = saved
    rmSync(home, { recursive: true, force: true })
  }
})

test('a missing engine gives the not-installed snapshot', async () => {
  const fake = fakeRunner()
  const host = mockHost({ settings: { demo: false, enginePath: NO_ENGINE } })
  const worker = await mountWorker(withRunner(fake.run), { host })
  const snap = (await worker.request('snapshot.get', { fresh: true })) as { engine: { health: string; headline: string } }
  assert.equal(snap.engine.health, 'missing')
  assert.equal(snap.engine.headline, 'anti-hall is not installed')
  assert.equal(fake.calls(), 0)
  await worker.deactivate()
})

test('status bar text', () => {
  assert.deepEqual(statusBarItem({ health: 'ok', tone: 'ok', version: '0.3.46+abc', needsYou: 2, held: 0 }, true).text, 'ah ✓ · 2 need you')
  assert.equal(statusBarItem({ health: 'ok', tone: 'ok', version: '0.3.46', needsYou: 0, held: 0 }, true).text, 'ah ✓')
  assert.equal(statusBarItem({ health: 'down', tone: 'bad', version: null, needsYou: 0, held: 0 }, true).tone, 'danger')
  assert.equal(statusBarItem({ health: 'missing', tone: 'bad', version: null, needsYou: 0, held: 0 }, true).text, 'ah ✗ not installed')
})

test('ui.show stores the view and tab the panel opens on, and nothing else', async () => {
  const host = mockHost({ settings: { demo: true, enginePath: NO_ENGINE } })
  const worker = await mountWorker(withRunner(fakeRunner().run), { host })
  assert.deepEqual(await worker.request('ui.show', { view: 'advanced', tab: 'live' }), { ok: true })
  assert.deepEqual(await worker.request('ui.show', { view: 'advanced', tab: '../x' }), { ok: true }, 'a bad tab name is ignored')
  assert.deepEqual(worker.refusals, [])
  await worker.deactivate()
})

test('the mesh stale-days default in the manifest matches the code default', async () => {
  const { readFileSync } = await import('node:fs')
  const { DEFAULT_MESH_STALE_DAYS } = await import('../shared/defaults.ts')
  const manifest = JSON.parse(readFileSync(new URL('../../orca-plugin.json', import.meta.url), 'utf8'))
  const setting = JSON.stringify(manifest).match(/"key":"meshStaleDays"[^}]*?"default":(\d+)/)
  assert.equal(Number(setting?.[1]), DEFAULT_MESH_STALE_DAYS)
})
