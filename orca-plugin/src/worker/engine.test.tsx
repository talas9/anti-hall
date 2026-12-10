// The engine contract: every argv the plugin can pass is a read-only form in the engine's OWN
// command registry (plugins/anti-hall/engine/defaults/commands.toml), read here, not a list kept
// by hand. The plugin writes, sends, acknowledges and updates nothing.
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import assert from 'node:assert/strict'
import { test } from 'orca/testing'
import { MAIL_READ_ARGV, interpretLines, argvFor, engineHome, antiHallHome, interpret, isSafetyKey, NEVER_WORDS, READ_VERBS, resolveEnginePath, withDeadline, makeRunner, type EngineCall, type Runner } from './engine.ts'

type Entry = { readOnly: boolean; args: string[]; flags: string[] }

/** `[cmd.<name>]` + `value = { …, read_only = …, read_only_args = […], read_only_flags = […] }`. */
function loadRegistry(): Map<string, Entry> {
  const file = join(import.meta.dirname, '..', '..', '..', 'plugins', 'anti-hall', 'engine', 'defaults', 'commands.toml')
  const text = readFileSync(file, 'utf8')
  const list = (body: string, key: string) => {
    const m = body.match(new RegExp(`\\b${key}\\s*=\\s*\\[([^\\]]*)\\]`))
    return m ? [...m[1]!.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map((x) => x[1]!) : []
  }
  const out = new Map<string, Entry>()
  let name: string | null = null
  for (const line of text.split('\n')) {
    const head = line.match(/^\[cmd\.([^\]]+)\]\s*$/)
    if (head) {
      name = head[1]!
      continue
    }
    if (/^\[/.test(line)) name = null
    const value = name ? line.match(/^value\s*=\s*\{(.*)\}\s*$/) : null
    if (!value || !name) continue
    const body = value[1]!.replace(/\bargs\s*=\s*"(?:[^"\\]|\\.)*"/, '')
    const ro = body.match(/\bread_only\s*=\s*(true|false)/)
    assert.ok(ro, `cmd.${name}: no read_only`)
    out.set(name, { readOnly: ro![1] === 'true', args: list(body, 'read_only_args'), flags: list(body, 'read_only_flags') })
  }
  return out
}

const REGISTRY = loadRegistry()

/** True when the registry says this argv changes no state: the command is read_only, or its first
 *  non-flag argument after the command ("" = none) is in read_only_args, or it carries a read_only_flags flag. */
function registeredReadOnly(argv: readonly string[]): boolean {
  const entry = REGISTRY.get(argv[0] ?? '')
  if (!entry) return false
  if (entry.readOnly) return true
  const first = argv.slice(1).find((w) => !w.startsWith('-')) ?? ''
  return entry.args.includes(first) || argv.some((w) => entry.flags.includes(w))
}

/** Every call the plugin can make, every kind argvFor answers. */
function everyCall(): EngineCall[] {
  return [...(Object.keys(READ_VERBS) as (keyof typeof READ_VERBS)[]).map((verb) => ({ kind: 'read', verb }) as EngineCall), { kind: 'mailRead' }]
}

test('the registry reads, and the checker tells read-only forms from the rest', () => {
  assert.ok(REGISTRY.size > 20, `only ${REGISTRY.size} commands read`)
  assert.ok(registeredReadOnly(['version', '--json']))
  assert.ok(registeredReadOnly(['mesh', 'unread', '--json']))
  assert.ok(!registeredReadOnly(['mesh', 'roster', '--all', '--json']), 'mesh roster without --db is not read-only')
  assert.ok(!registeredReadOnly(['up' + 'date', '--check', '--json']), 'the updater is not read-only, even its check')
  assert.ok(!registeredReadOnly(['settings', 'set', 'a.b', 'x']))
  assert.ok(!registeredReadOnly(['no-such-verb']))
})

test('every argv the plugin can pass is a read-only form in the engine registry, with --json', () => {
  const calls = everyCall()
  assert.ok(calls.length >= Object.keys(READ_VERBS).length + 1)
  for (const call of calls) {
    const argv = argvFor(call)
    assert.ok(argv, `${JSON.stringify(call)} has an argv`)
    assert.ok(registeredReadOnly(argv!), `${argv!.join(' ')} is not a read-only form in commands.toml`)
    assert.equal(argv![argv!.length - 1], '--json', `${argv!.join(' ')} must ask for JSON`)
  }
})

test('no read argv holds a NEVER word, and the write words stay forbidden', () => {
  const words = new Set<string>(NEVER_WORDS)
  for (const verb of Object.keys(READ_VERBS) as (keyof typeof READ_VERBS)[]) {
    const argv = argvFor({ kind: 'read', verb })
    assert.ok(argv)
    for (const word of argv!) assert.ok(!words.has(word), `${verb} uses ${word}`)
  }
  for (const word of ['--owner-force', '--confirmed', 'dump', 'read', 'send', 'run', 'archive', 'stop', 'kill', 'hook', 'heal', 'set', 'reset', 'afk', 'ack', 'inbox', 'up' + 'date', 'force', 'rollback'])
    assert.ok(words.has(word), `${word} must stay forbidden`)
})

test('argvFor answers only the read and mailbox call kinds; anything else is refused', () => {
  assert.equal(argvFor({ kind: 'read', verb: 'settings' as never }), null)
  assert.equal(argvFor({ kind: 'read', verb: 'toString' as never }), null)
  for (const kind of ['set', 'reset', 'afk', 'mailAck', 'up' + 'date', 'up' + 'dateCheck']) {
    assert.equal(argvFor({ kind, key: 'nudges.enabled', value: 'false', on: true, through: 7, action: 'now' } as unknown as EngineCall), null, `${kind} must be refused`)
  }
  assert.deepEqual(argvFor({ kind: 'mailRead' }), [...MAIL_READ_ARGV])
})

test('safety keys', () => {
  assert.ok(isSafetyKey('guards.broadKill'))
  assert.ok(isSafetyKey('safety.editGuard'))
  assert.ok(!isSafetyKey('nudges.enabled'))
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

test('owner mailbox reader: JSON lines, refusal kept', () => {
  const rows = interpretLines('{"seq":1,"body":"a"}\n{"seq":2,"body":"b"}\n', '', 0)
  assert.deepEqual(rows.ok && rows.json, [{ seq: 1, body: 'a' }, { seq: 2, body: 'b' }])
  const refused = interpretLines('{"error":"mesh is not available to unresolved sessions"}', '', 1)
  assert.equal(!refused.ok && refused.state, 'refused')
})

test('a deadline binds every call, and a call after it starts no process', async () => {
  const seen: (number | undefined)[] = []
  const inner: Runner = async (_call, options) => {
    seen.push(options?.deadline)
    return { ok: true, json: {}, ms: 0 }
  }
  const bound = withDeadline(inner, 1000)
  await bound({ kind: 'read', verb: 'version' })
  await bound({ kind: 'read', verb: 'version' }, { deadline: 500 })
  assert.deepEqual(seen, [1000, 500])
  // a real runner past its deadline answers timeout before it looks for the engine
  const run = makeRunner({ enginePath: '/nonexistent/anti-hall-test/ah-engine' })
  const late = await run({ kind: 'read', verb: 'version' }, { deadline: Date.now() - 1 })
  assert.equal(!late.ok && late.state, 'timeout')
})
