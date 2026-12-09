// Shows this plugin's panel when the person clicks the status bar item. Orca's plugin API has no
// call that opens a panel; its CLI does (`orca plugin open <plugin-key> --panel <id>`), so the
// worker runs that one command, only on that click. It never raises the window.
import { execFile } from 'node:child_process'
import { access, constants } from 'node:fs/promises'

export const PLUGIN_ID = 'anti-hall'
export const PANEL_ID = 'anti-hall'

type Exec = (file: string, args: string[]) => Promise<{ stdout: string; ok: boolean }>

const defaultExec: Exec = (file, args) =>
  new Promise((resolve) => {
    execFile(file, args, { timeout: 10_000, maxBuffer: 2 * 1024 * 1024, windowsHide: true, encoding: 'utf8' }, (error, stdout) => {
      resolve({ stdout: String(stdout), ok: !error })
    })
  })

/** The Orca CLI: the setting, the one Orca says it runs as, or the one inside the app bundle. */
export async function findOrcaCli(setting: unknown, env: NodeJS.ProcessEnv = process.env): Promise<string | null> {
  const candidates = [
    typeof setting === 'string' ? setting.trim() : '',
    env.ORCA_CLI_COMMAND ?? '',
    '/Applications/Orca.app/Contents/Resources/bin/orca',
    '/usr/local/bin/orca',
    '/usr/bin/orca-ide'
  ].filter(Boolean)
  for (const path of candidates) {
    try {
      await access(path, constants.X_OK)
      return path
    } catch {
      // try the next
    }
  }
  return null
}

/** The installed copy's key (`<publisher>.anti-hall`) among `orca plugin list --json`'s rows.
 *  Prefers a running copy with panels; any publisher matches, so an installed and a development copy both work. */
export function chooseKey(listJson: unknown): string | null {
  const result = (listJson as { result?: { plugins?: unknown } } | null)?.result
  const plugins = Array.isArray(result?.plugins) ? (result!.plugins as Record<string, unknown>[]) : []
  const ours = plugins.filter((p) => typeof p?.pluginKey === 'string' && (p.pluginKey as string).endsWith(`.${PLUGIN_ID}`))
  const running = ours.filter((p) => p.status === 'running' || p.status === 'idle')
  const pick = running[0] ?? ours[0]
  return pick ? String(pick.pluginKey) : null
}

export async function openOwnPanel(cliSetting: unknown, exec: Exec = defaultExec): Promise<string> {
  const cli = await findOrcaCli(cliSetting)
  if (!cli) throw new Error('anti-hall could not find the Orca CLI; set its path in the plugin settings')
  const list = await exec(cli, ['plugin', 'list', '--json'])
  let parsed: unknown = null
  try {
    parsed = JSON.parse(list.stdout)
  } catch {
    parsed = null
  }
  const key = chooseKey(parsed)
  if (!key) throw new Error('anti-hall could not find itself in `orca plugin list`')
  const opened = await exec(cli, ['plugin', 'open', key, '--panel', PANEL_ID, '--json'])
  if (!opened.ok) throw new Error('orca plugin open failed')
  return 'anti-hall panel shown'
}
