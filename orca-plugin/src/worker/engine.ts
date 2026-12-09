// The only code that starts the anti-hall engine. It runs a fixed list of verbs the engine
// registers as read-only (`read_only = true` in its commands.toml, or a form listed in
// `read_only_args`): those change no state. The plugin is read-only: it never sets a setting,
// never runs the updater beyond its release check, never sends, acknowledges or decides anything.
// Every change is shown as a command for the person to type (copyCommand, UPDATE_COMMANDS).
// engine.test.ts holds this file to that contract.
import { execFile } from 'node:child_process'
import { access, constants } from 'node:fs/promises'
import { homedir } from 'node:os'
import { join } from 'node:path'
import type { SourceState } from '../shared/types.ts'

/** Every fixed argv this plugin may pass to the engine. Exact match only. */
export const READ_VERBS = {
  version: ['version', '--json'],
  status: ['status', '--json'],
  agents: ['query', 'agents', '--limit', '200', '--json'],
  blocks: ['query', 'guard_blocks', '--window', '1d', '--limit', '1000', '--json'],
  metrics: ['metrics', '--json'],
  meshUnread: ['mesh', 'unread', '--json'],
  /** Every workspace the engine knows, archived ones too: the titles behind the mailbox ids. */
  meshRoster: ['mesh', 'roster', '--all', '--json'],
  /** Guard decisions today: rows by outcome, the full telemetry summary in meta (`query` is read-only). */
  outcomes: ['query', 'outcomes', '--window', '1d', '--json'],
  /** Per-check decision counts today (`query` is read-only): which rules advised or blocked. */
  checks: ['query', 'checks', '--window', '1d', '--limit', '500', '--json']
} as const satisfies Record<string, readonly string[]>

export type ReadVerb = keyof typeof READ_VERBS

/** The updater's release check (`--check-release`): it asks for the newest release of the channel
 *  and changes nothing (the updater, not this plugin, contacts GitHub). The only updater call this
 *  plugin runs: on a click, or hourly when the plugin setting allows it. */
export const UPDATE_CHECK_ARGV = ['update', '--check-release', '--channel', 'stable', '--json'] as const

/** The updater commands a person types. The plugin never runs them; the panel copies them. */
export const UPDATE_COMMANDS = {
  check: 'ah-engine update --check-release --channel stable',
  now: 'ah-engine update --channel stable',
  force: 'ah-engine update --channel stable --force --yes',
  rollback: 'ah-engine update --rollback',
  client: 'ah-engine update'
} as const satisfies Record<string, string>

export type UpdateAction = keyof typeof UPDATE_COMMANDS

/** The owner's mailbox (`admin`), newest messages. `mesh read <id>` is the engine's read-only
 *  reader: it opens the store read-only and moves no cursor, so reading never marks anything read.
 *  The word `read` is in NEVER_WORDS for every other call; this fixed argv is the one exception. */
export const MAIL_READ_ARGV = ['mesh', 'read', 'admin', '--last', '30', '--json'] as const

/** The command a person types for an update action. */
export function updateCopyCommand(action: UpdateAction): string {
  return UPDATE_COMMANDS[action]
}

/** A setting key as the engine names it: `section.key` (keys may be dotted further). */
export const SETTING_KEY = /^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z0-9_]+)+$/

/** Sections whose every key is a safety switch or a guard (shown with a safety chip). */
export const SAFETY_SECTIONS = new Set(['safety', 'guards'])

/** Words that make an engine call owner-level, mutating or message-sending. argvFor refuses any
 *  read argv holding one. `read` and `update` appear only in their one fixed argv each. */
export const NEVER_WORDS = [
  'set',
  'reset',
  'afk',
  'ack',
  'inbox',
  'force',
  'yes',
  'rollback',
  'update',
  '--owner-force',
  '--confirmed',
  'trust',
  'dump',
  'read',
  'send',
  'heal',
  'apply',
  'undo',
  '--repair',
  '--fix',
  'run',
  'rollup',
  'archive',
  'stop',
  'restore',
  'tick',
  'kill',
  'hook',
  'report',
  'rule',
  'judge',
  'trust-command-allow',
  'trust-edit-allow'
] as const

export type EngineCall = { kind: 'read'; verb: ReadVerb } | { kind: 'updateCheck' } | { kind: 'mailRead' }

/** NEVER_WORDS without leading dashes, so `--fix`, `-fix` and `fix` are all caught. */
const NEVER = new Set<string>(NEVER_WORDS.map((w) => w.replace(/^-+/, '')))
const bare = (word: string) => word.replace(/^-+/, '')

/** The argv for a call, or null when the call is not one this plugin may make. */
export function argvFor(call: EngineCall): string[] | null {
  switch (call.kind) {
    case 'read': {
      const argv = Object.prototype.hasOwnProperty.call(READ_VERBS, call.verb) ? [...READ_VERBS[call.verb]] : null
      return argv && !argv.some((word) => NEVER.has(bare(word)) || word.split('.').some((part) => NEVER.has(bare(part)))) ? argv : null
    }
    case 'mailRead':
      // fixed argv, checked by engine.test.ts: the only call allowed to hold the word `read`
      return [...MAIL_READ_ARGV]
    case 'updateCheck':
      // fixed argv, checked by engine.test.ts: the only call allowed to hold the word `update`
      return [...UPDATE_CHECK_ARGV]
    default:
      return null
  }
}

/** True for a key in a safety or guards section. */
export function isSafetyKey(key: string): boolean {
  return SAFETY_SECTIONS.has(key.split('.')[0] ?? '')
}

/** The command a person types to change (`value`) or reset (`null`) a setting themselves. */
export function copyCommand(key: string, value: string | null): string {
  return value === null ? `ah-engine settings reset ${key}` : `ah-engine settings set ${key} ${value}`
}

export type Answer = { ok: true; json: unknown } | { ok: false; state: Exclude<SourceState, 'ok'>; message: string }

export type RunResult = Answer & { ms: number }

export type Runner = (call: EngineCall, options?: { cwd?: string }) => Promise<RunResult>

/** The engine path from the setting, or the default install location. `~` expands to home. */
export function resolveEnginePath(setting: unknown, home: string = homedir()): string {
  const raw = typeof setting === 'string' ? setting.trim() : ''
  if (!raw) return join(home, '.anti-hall', 'ah-engine', 'bin', 'ah-engine')
  if (raw === '~') return home
  if (raw.startsWith('~/')) return join(home, raw.slice(2))
  return raw
}

/** The engine's state folder: the parent of its bin folder (…/ah-engine/bin/ah-engine -> …/ah-engine). */
export function engineHome(enginePath: string): string {
  const parts = enginePath.split(/[\\/]+/)
  return parts.slice(0, -2).join('/') || '/'
}

/** anti-hall's own folder (…/.anti-hall), one above the engine's. */
export function antiHallHome(enginePath: string): string {
  const parts = engineHome(enginePath).split('/')
  return parts.slice(0, -1).join('/') || '/'
}

export async function engineExists(enginePath: string): Promise<boolean> {
  try {
    await access(enginePath, constants.X_OK)
    return true
  } catch {
    return false
  }
}

/** The environment the engine runs in: a plain process of this user, as from a terminal. Only
 *  what the engine needs to find its files and helpers is passed; nothing from Orca or an agent. */
export function engineEnv(source: NodeJS.ProcessEnv = process.env): Record<string, string> {
  const home = source.HOME ?? homedir()
  const extra = ['/opt/homebrew/bin', '/usr/local/bin', '/usr/bin', '/bin', '/usr/sbin', '/sbin']
  const path = [...(source.PATH ?? '').split(':').filter(Boolean), ...extra]
  const env: Record<string, string> = { HOME: home, PATH: [...new Set(path)].join(':') }
  for (const key of ['USER', 'LOGNAME', 'LANG', 'LC_ALL', 'TMPDIR', 'SHELL'] as const) {
    const value = source[key]
    if (value) env[key] = value
  }
  return env
}

const ROLE_REFUSED_EXIT = 77
const CHECK_TIMEOUT_MS = 45_000

/** Reads the engine's answer: JSON on stdout, or `{"error": …}`, or a non-zero exit. */
export function interpret(stdout: string, stderr: string, exitCode: number | null): Answer {
  const text = stdout.trim()
  let json: unknown = undefined
  if (text) {
    try {
      json = JSON.parse(text)
    } catch {
      json = undefined
    }
  }
  const record = json && typeof json === 'object' && !Array.isArray(json) ? (json as Record<string, unknown>) : null
  const errorText = record && typeof record.error === 'string' ? record.error : null
  if (exitCode === ROLE_REFUSED_EXIT || (errorText && /not available to/i.test(errorText))) {
    return { ok: false, state: 'refused', message: firstLine(errorText ?? stderr) || 'the engine refused this read' }
  }
  if (errorText) return { ok: false, state: 'unavailable', message: firstLine(errorText) }
  if (record && record.ok === false) return { ok: false, state: 'unavailable', message: 'the engine answered not ok' }
  if (json !== undefined && (exitCode === 0 || exitCode === null)) return { ok: true, json }
  if (json === undefined && text && exitCode === 0) return { ok: false, state: 'error', message: 'the engine did not answer JSON' }
  return { ok: false, state: 'unavailable', message: firstLine(stderr) || firstLine(text) || `exit ${exitCode}` }
}

/** The mailbox reader prints one JSON object per line. A line holding `{"error": …}` is the engine's refusal. */
export function interpretLines(stdout: string, stderr: string, exitCode: number | null): Answer {
  const rows: unknown[] = []
  for (const line of stdout.split('\n')) {
    const t = line.trim()
    if (!t) continue
    try {
      rows.push(JSON.parse(t))
    } catch {
      return interpret(stdout, stderr, exitCode)
    }
  }
  const first = rows[0] as { error?: unknown } | undefined
  if (first && typeof first.error === 'string') return interpret(stdout, stderr, exitCode)
  if (exitCode === 0 || exitCode === null) return { ok: true, json: rows }
  return interpret(stdout, stderr, exitCode)
}

/** Reads the updater's release check: its last stdout line is JSON. A role refusal and every
 *  failure keep the engine's own first line, so the panel can show it plainly. */
export function interpretCheck(stdout: string, stderr: string, exitCode: number | null): Answer {
  const all = `${stdout}\n${stderr}`
  if (exitCode === ROLE_REFUSED_EXIT || /owner-level verb|not available to|--owner-force/i.test(all)) {
    const line = all.split('\n').map((l) => l.trim()).find((l) => /owner-level|not available to|owner-force/i.test(l)) ?? firstLine(all)
    return { ok: false, state: 'refused', message: firstLine(line) || 'the engine refused this check' }
  }
  const last = stdout.trim().split('\n').filter(Boolean).pop() ?? ''
  try {
    const j = JSON.parse(last) as Record<string, unknown>
    if (typeof j.error === 'string') return { ok: false, state: 'unavailable', message: firstLine(j.error) }
    return { ok: true, json: j }
  } catch {
    return { ok: false, state: 'error', message: firstLine(stderr) || firstLine(stdout) || 'the updater did not answer JSON' }
  }
}

export function firstLine(text: string | null | undefined): string {
  const stripped = String(text ?? '').replace(/\u001b\[[0-9;]*m/g, '')
  const line = stripped.split('\n').find((l) => l.trim()) ?? ''
  return line.trim().replace(/^[❌⚠️⛔]\s*/u, '').slice(0, 240)
}

export type RunnerOptions = { enginePath: string; timeoutMs?: number; maxBytes?: number; env?: Record<string, string> }

/** A runner that refuses anything argvFor refuses before starting a process, and runs one call at
 *  a time so the plugin never adds a burst of load to the engine. */
export function makeRunner(options: RunnerOptions): Runner {
  const { enginePath, timeoutMs = 10_000, maxBytes = 8 * 1024 * 1024, env = engineEnv() } = options
  let queue: Promise<unknown> = Promise.resolve()
  return (call, runOptions = {}) => {
    const task = async (): Promise<RunResult> => {
      const started = Date.now()
      const argv = argvFor(call)
      if (!argv) return { ok: false, state: 'error', message: 'not a call this plugin makes', ms: 0 }
      if (!(await engineExists(enginePath))) return { ok: false, state: 'missing', message: 'anti-hall engine not found', ms: 0 }
      return await new Promise<RunResult>((resolve) => {
        execFile(
          enginePath,
          argv,
          { cwd: runOptions.cwd, env, timeout: call.kind === 'updateCheck' ? CHECK_TIMEOUT_MS : timeoutMs, maxBuffer: maxBytes, windowsHide: true, encoding: 'utf8' },
          (error, stdout, stderr) => {
            const ms = Date.now() - started
            const err = error as (NodeJS.ErrnoException & { killed?: boolean; code?: number | string }) | null
            if (err?.killed) return resolve({ ok: false, state: 'timeout', message: 'no answer in time', ms })
            if (err?.code === 'ENOENT') return resolve({ ok: false, state: 'missing', message: 'anti-hall engine not found', ms })
            if (err?.code === 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER') return resolve({ ok: false, state: 'error', message: 'answer too large', ms })
            const exitCode = err ? (typeof err.code === 'number' ? err.code : 1) : 0
            const answer =
              call.kind === 'updateCheck'
                ? interpretCheck(String(stdout), String(stderr), exitCode)
                : call.kind === 'mailRead'
                  ? interpretLines(String(stdout), String(stderr), exitCode)
                  : interpret(String(stdout), String(stderr), exitCode)
            resolve({ ...answer, ms } as RunResult)
          }
        )
      })
    }
    const next = queue.then(task, task)
    queue = next.catch(() => undefined)
    return next
  }
}
