// The engine contract: only registered read-only verbs. The plugin writes, sends and acknowledges nothing.
import assert from 'node:assert/strict'
import { test } from 'orca/testing'
import { MAIL_READ_ARGV, UPDATE_CHECK_ARGV, UPDATE_COMMANDS, interpretLines, interpretCheck, updateCopyCommand, argvFor, copyCommand, engineHome, antiHallHome, interpret, isSafetyKey, NEVER_WORDS, READ_VERBS, resolveEnginePath, type EngineCall } from './engine.ts'

// The verbs the engine registers as read-only (`read_only = true`, or a `read_only_args` form) in
// its commands.toml. Any argv this plugin reads with must start with one of these.
const REGISTERED_READ_ONLY = [['version'], ['status'], ['metrics'], ['query'], ['mesh', 'unread'], ['mesh', 'roster', '--all']]

test('every read argv is a registered read-only verb form with --json', () => {
  for (const [name, argv] of Object.entries(READ_VERBS)) {
    assert.ok(
      REGISTERED_READ_ONLY.some((prefix) => prefix.every((word, i) => argv[i] === word)),
      `${name}: ${argv.join(' ')} is not a registered read-only form`
    )
    assert.equal(argv[argv.length - 1], '--json', `${name} must ask for JSON`)
  }
})

test('no read argv holds a NEVER word, and the write words stay forbidden', () => {
  const words = new Set<string>(NEVER_WORDS)
  for (const verb of Object.keys(READ_VERBS) as (keyof typeof READ_VERBS)[]) {
    const argv = argvFor({ kind: 'read', verb })
    assert.ok(argv)
    for (const word of argv!) assert.ok(!words.has(word), `${verb} uses ${word}`)
  }
  for (const word of ['--owner-force', '--confirmed', 'dump', 'read', 'send', 'run', 'archive', 'stop', 'kill', 'hook', 'heal', 'set', 'reset', 'afk', 'ack', 'inbox', 'update', 'force', 'rollback'])
    assert.ok(words.has(word), `${word} must stay forbidden`)
})

test('argvFor answers only the three read call kinds; anything else is refused', () => {
  assert.equal(argvFor({ kind: 'read', verb: 'settings' as never }), null)
  assert.equal(argvFor({ kind: 'read', verb: 'toString' as never }), null)
  for (const kind of ['set', 'reset', 'afk', 'mailAck', 'update']) {
    assert.equal(argvFor({ kind, key: 'nudges.enabled', value: 'false', on: true, through: 7, action: 'now' } as unknown as EngineCall), null, `${kind} must be refused`)
  }
})

test('the only argv holding `read` or `update` are their one fixed read-only forms', () => {
  assert.deepEqual(argvFor({ kind: 'mailRead' }), [...MAIL_READ_ARGV])
  assert.deepEqual(argvFor({ kind: 'updateCheck' }), [...UPDATE_CHECK_ARGV])
  assert.deepEqual([...UPDATE_CHECK_ARGV], ['update', '--check-release', '--channel', 'stable', '--json'])
  assert.deepEqual([...MAIL_READ_ARGV], ['mesh', 'read', 'admin', '--last', '30', '--json'])
})

test('safety keys and their copy commands', () => {
  assert.ok(isSafetyKey('guards.broadKill'))
  assert.ok(isSafetyKey('safety.editGuard'))
  assert.ok(!isSafetyKey('nudges.enabled'))
  assert.equal(copyCommand('guards.broadKill', 'false'), 'ah-engine settings set guards.broadKill false')
  assert.equal(copyCommand('guards.broadKill', null), 'ah-engine settings reset guards.broadKill')
})

test('engine paths', () => {
  assert.equal(resolveEnginePath('', '/home/u'), '/home/u/.anti-hall/ah-engine/bin/ah-engine')
  assert.equal(resolveEnginePath('~/bin/ah', '/home/u'), '/home/u/bin/ah')
  assert.equal(engineHome('/home/u/.anti-hall/ah-engine/bin/ah-engine'), '/home/u/.anti-hall/ah-engine')
  assert.equal(antiHallHome('/home/u/.anti-hall/ah-engine/bin/ah-engine'), '/home/u/.anti-hall')
})

test('interpret: JSON, role refusal, error object, junk', () => {
  assert.deepEqual(interpret('{"version":"1"}', '', 0), { ok: true, json: { version: '1' } })
  const refused = interpret('{"error":"anti-hall engine: `status` is not available to unresolved sessions."}', '', 77)
  assert.equal(refused.ok, false)
  assert.equal(!refused.ok && refused.state, 'refused')
  const unavailable = interpret('{"error":"no store","ok":false}', '', 1)
  assert.equal(!unavailable.ok && unavailable.state, 'unavailable')
  const junk = interpret('hello', '', 0)
  assert.equal(!junk.ok && junk.state, 'error')
  const failed = interpret('', '\u001b[31mError: boom\u001b[0m', 1)
  assert.equal(!failed.ok && failed.message, 'Error: boom')
})

test('updater: the panel copies commands, the worker runs only the release check', () => {
  assert.deepEqual(Object.keys(UPDATE_COMMANDS).sort(), ['check', 'client', 'force', 'now', 'rollback'])
  assert.equal(updateCopyCommand('force'), 'ah-engine update --channel stable --force --yes')
  assert.equal(updateCopyCommand('check'), 'ah-engine update --check-release --channel stable')
})

test('check answers: role refusal text kept, JSON parsed, error kept', () => {
  const refusal = 'update is an owner-level verb: under this harness an agent caller runs it only on the owner’s request.'
  const r = interpretCheck('', refusal, 1)
  assert.equal(!r.ok && r.state, 'refused')
  assert.match(!r.ok ? r.message : '', /owner-level verb/)
  const ok = interpretCheck('{"channel":"stable","tag":"ah-engine-v0.3.47","version":"0.3.47","asset_available":true}\n', '', 0)
  assert.deepEqual(ok.ok && ok.json, { channel: 'stable', tag: 'ah-engine-v0.3.47', version: '0.3.47', asset_available: true })
  const bad = interpretCheck('{"channel":"stable","error":"cannot reach GitHub"}', '', 1)
  assert.equal(!bad.ok && bad.message, 'cannot reach GitHub')
  const junk = interpretCheck('not json', '', 0)
  assert.equal(!junk.ok && junk.state, 'error')
})

test('owner mailbox reader: JSON lines, refusal kept', () => {
  const rows = interpretLines('{"seq":1,"body":"a"}\n{"seq":2,"body":"b"}\n', '', 0)
  assert.deepEqual(rows.ok && rows.json, [{ seq: 1, body: 'a' }, { seq: 2, body: 'b' }])
  const refused = interpretLines('{"error":"mesh is not available to unresolved sessions"}', '', 1)
  assert.equal(!refused.ok && refused.state, 'refused')
})
