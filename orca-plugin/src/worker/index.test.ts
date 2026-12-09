// The worker over Orca's mock host: sample data, the status bar item and the read-only contract.
// The engine is never started: every test passes a fake runner.
import assert from 'node:assert/strict'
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
  const check = (await worker.request('update.check')) as { ok: boolean; copy?: string }
  assert.equal(check.ok, false)
  assert.equal(check.copy, 'ah-engine update --check-release --channel stable')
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
    ['afk.set', { on: true }],
    ['mail.ack', { projectPath: '/x', through: 7 }]
  ] as const) {
    await assert.rejects(worker.request(name as never, input as never), `${name} must have no handler`)
  }
  assert.equal(fake.calls(), before, 'no engine call for a write request')
  await worker.deactivate()
})

test('the release check runs only the fixed check argv', async () => {
  const kinds: string[] = []
  const run: Runner = async (call) => {
    kinds.push(call.kind)
    return call.kind === 'updateCheck' ? { ok: true, json: { channel: 'stable', version: '0.3.60', tag: 'ah-engine-v0.3.60', asset_available: true }, ms: 0 } : { ok: true, json: {}, ms: 0 }
  }
  const host = mockHost({ settings: { demo: false, enginePath: NO_ENGINE } })
  const worker = await mountWorker(withRunner(run), { host })
  const r = (await worker.request('update.check')) as { ok: boolean; message: string }
  assert.equal(r.ok, true)
  assert.match(r.message, /0\.3\.60/)
  assert.ok(kinds.includes('updateCheck'))
  assert.ok(kinds.every((k) => k === 'updateCheck' || k === 'read' || k === 'mailRead'), kinds.join(','))
  await worker.deactivate()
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
