// Read-only file access, for the data no engine verb exposes: the engine log tail (holds,
// owner-force grants, error lines), the daemon heartbeat, the dogfood inbox and the per-session
// task snapshots. Every read is bounded and opens files read-only; nothing here writes.
import { open, readdir, readFile, stat } from 'node:fs/promises'
import { join } from 'node:path'

/** The last `maxBytes` of a file, starting at a line boundary. Empty when it cannot be read. */
export async function readTail(path: string, maxBytes = 512 * 1024): Promise<string> {
  let handle
  try {
    handle = await open(path, 'r')
    const { size } = await handle.stat()
    const start = Math.max(0, size - maxBytes)
    const buffer = Buffer.alloc(size - start)
    await handle.read(buffer, 0, buffer.length, start)
    const text = buffer.toString('utf8')
    return start > 0 ? text.slice(text.indexOf('\n') + 1) : text
  } catch {
    return ''
  } finally {
    await handle?.close()
  }
}

export async function readSmall(path: string, maxBytes = 2 * 1024 * 1024): Promise<string | null> {
  try {
    const info = await stat(path)
    if (!info.isFile() || info.size > maxBytes) return null
    return await readFile(path, 'utf8')
  } catch {
    return null
  }
}

/** Age in seconds of the daemon's heartbeat file, and whether the pid on its first line runs.
 *  The daemon rewrites the file while it runs. */
export async function heartbeat(engineHome: string, now = Date.now()): Promise<{ ageS: number | null; alive: boolean }> {
  const path = join(engineHome, 'daemon.heartbeat')
  try {
    const [info, text] = await Promise.all([stat(path), readFile(path, 'utf8')])
    const pid = Number(text.split('\n')[0])
    let alive = false
    if (Number.isInteger(pid) && pid > 1) {
      try {
        process.kill(pid, 0) // signal 0: only asks whether the process exists
        alive = true
      } catch (error) {
        alive = (error as NodeJS.ErrnoException).code === 'EPERM'
      }
    }
    return { ageS: Math.max(0, Math.round((now - info.mtimeMs) / 1000)), alive }
  } catch {
    return { ageS: null, alive: false }
  }
}

/** The newest task snapshot per session for the sessions in `sessions`. */
export async function taskSnapshots(engineHome: string, sessions: ReadonlySet<string>, pick: (name: string) => string | null): Promise<unknown[]> {
  const dir = join(engineHome, 'task-snapshots')
  let names: string[]
  try {
    names = await readdir(dir)
  } catch {
    return []
  }
  const newest = new Map<string, { name: string; mtime: number }>()
  for (const name of names) {
    const session = pick(name)
    if (!session || !sessions.has(session)) continue
    try {
      const { mtimeMs } = await stat(join(dir, name))
      const seen = newest.get(session)
      if (!seen || mtimeMs > seen.mtime) newest.set(session, { name, mtime: mtimeMs })
    } catch {
      // gone between readdir and stat
    }
  }
  const out: unknown[] = []
  for (const { name } of newest.values()) {
    const text = await readSmall(join(dir, name), 1024 * 1024)
    if (!text) continue
    try {
      out.push(JSON.parse(text))
    } catch {
      // a snapshot being rewritten: skip it this round
    }
  }
  return out
}

/** anti-hall's plugin folder, as the engine's install record names it (`plugin_root`). */
export async function pluginRoot(engineHome: string): Promise<string | null> {
  const text = await readSmall(join(engineHome, 'install.json'), 64 * 1024)
  if (!text) return null
  try {
    const root = (JSON.parse(text) as { plugin_root?: unknown }).plugin_root
    return typeof root === 'string' && root ? root : null
  } catch {
    return null
  }
}

/** The setting registry the engine ships (`engine/defaults/settings_cli.toml`), as text. */
export async function settingsRegistryText(root: string | null): Promise<string | null> {
  return root ? readSmall(join(root, 'engine', 'defaults', 'settings_cli.toml'), 2 * 1024 * 1024) : null
}

/** One of the engine's shipped config files (`engine/defaults/<name>`), as text. */
export async function engineDefaultText(root: string | null, name: string): Promise<string | null> {
  return root && /^[a-z_]+\.toml$/.test(name) ? readSmall(join(root, 'engine', 'defaults', name), 2 * 1024 * 1024) : null
}

/** When a file was created (its birth time, else its change time), ms; null when it cannot be read. */
export async function createdAt(path: string): Promise<number | null> {
  if (!path) return null
  try {
    const info = await stat(path)
    const t = info.birthtimeMs > 0 ? info.birthtimeMs : info.ctimeMs
    return Number.isFinite(t) && t > 0 ? t : null
  } catch {
    return null
  }
}

/** A session's project task store (`<checkout>/.anti-hall/tasks/store/<session>.json`) and when it
 *  last changed; null when there is none. */
export async function taskStore(projectPath: string, session: string): Promise<{ json: unknown; mtime: number } | null> {
  if (!projectPath.startsWith('/') || !/^[0-9a-f-]{36}$/i.test(session)) return null
  const path = join(projectPath, '.anti-hall', 'tasks', 'store', `${session}.json`)
  try {
    const { mtimeMs } = await stat(path)
    const text = await readSmall(path, 2 * 1024 * 1024)
    return text ? { json: JSON.parse(text), mtime: mtimeMs } : null
  } catch {
    return null
  }
}

/** Every defect record file (`<fp>.jsonl`) in the store, read once per `maxAgeMs`. */
let defectCache: { dir: string; at: number; files: { fp: string; text: string }[] } | null = null

export const DEFECT_FILE_CAP = 2000

export async function defectFiles(dir: string, now = Date.now(), maxAgeMs = 5 * 60_000): Promise<{ fp: string; text: string }[]> {
  if (defectCache && defectCache.dir === dir && now - defectCache.at < maxAgeMs) return defectCache.files
  let names: string[]
  try {
    names = (await readdir(dir)).filter((n) => /^[0-9a-f]{6,64}\.jsonl$/i.test(n)).slice(0, DEFECT_FILE_CAP + 1)
  } catch {
    return []
  }
  const files: { fp: string; text: string }[] = []
  // one past the cap is read so callers can tell the store held more
  for (const name of names) {
    const text = await readSmall(join(dir, name), 512 * 1024)
    if (text) files.push({ fp: name.replace(/\.jsonl$/i, ''), text })
  }
  defectCache = { dir, at: now, files }
  return files
}

export function forgetDefectCache(): void {
  defectCache = null
}
