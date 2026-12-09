// The panel's pure render functions and stylesheet, checked in Node.
import { readFileSync } from 'node:fs'
import assert from 'node:assert/strict'
import { test } from 'orca/testing'
// @ts-expect-error plain JS module without type declarations
import * as render from '../panel/render.js'
// @ts-expect-error plain JS module without type declarations
import * as live from '../panel/live.js'
// @ts-expect-error plain JS module without type declarations
import * as scope from '../panel/scope.js'
// @ts-expect-error plain JS module without type declarations
import * as simple from '../panel/simple.js'
// @ts-expect-error plain JS module without type declarations
import { shq } from '../panel/format.js'
import { demoSnapshot, busySnapshot } from './worker/demo.ts'

const now = Date.now()
const baseState = () => ({
  snapshot: demoSnapshot(now),
  error: null,
  busy: false,
  toast: '',
  view: 'simple',
  tab: 'overview',
  scope: 'all',
  focus: null as null | { workspaceId: string | null; branch: string | null; displayName: string | null },
  quickOpen: false,
  openMsgs: new Set<string>(),
  showIdle: false,
  notice: null,
  updateBusy: null,
  updateResult: null,
  confirm: null,
  guardWindow: '1d',
  readIds: new Set<string>(),
  showRead: false,
  openCards: new Set<string>(),
  filters: { status: '', project: '', cls: '', check: '' },
  settingsQuery: '',
  changedOnly: false,
  now
})

test('simple view order: needs you, agents, work progress, anti-hallucination, health, switches, footer', () => {
  const state = baseState()
  state.snapshot.engine = { ...state.snapshot.engine, breached: ['mem'], tone: 'warn', health: 'degraded' }
  state.snapshot.diagnostics = { ...state.snapshot.diagnostics, memMb: 179, memBudgetMb: 150 }
  const html = render.renderApp(state)
  const order = ['Needs you', 'Agents', 'Work progress', 'Anti-hallucination today', 'Memory 179/150 MB', 'Switches', 'plugin 0.1.0'].map((s) => html.indexOf(s))
  assert.ok(order.every((i: number) => i > 0), JSON.stringify(order))
  assert.deepEqual([...order].sort((a, b) => a - b), order)
  // moved to Advanced
  assert.doesNotMatch(html, /PRs merged|Quick settings|class="card |Auto-handover|Held:|done but not archived/)
  assert.doesNotMatch(html, /Fix the cart total rounding/)
  // switches: AFK and auto update only
  assert.match(html, /AFK mode[\s\S]*Auto update/)
})

test('simple widgets hide when empty, and a calm line says nothing needs you', () => {
  const state = baseState()
  const s = state.snapshot
  s.inbox = s.inbox.filter((i) => !i.ownerAction)
  s.cards = []
  s.tasks = { available: false, note: null, windows: [] }
  s.ah = { since: null, checks: null, blocked: null, warned: null, passed: null, skipped: null, failed: null, claimsFlagged: null }
  s.plans = []
  s.inbox = []
  s.guards.blocks = []
  s.defects = []
  const html = render.renderSimple(state)
  assert.match(html, /Nothing needs you/)
  assert.doesNotMatch(html, /Needs you<|h-agents|Work progress|Anti-hallucination today|health-toggle/)
  assert.match(html, /Switches/)
})

test('a widget that throws becomes one line, the rest still draws', () => {
  const state = baseState()
  ;(state.snapshot as unknown as { tasks: unknown }).tasks = { windows: [{ get active(): never { throw new Error('bad shape') } }] }
  const html = render.renderSimple(state)
  assert.match(html, /Work progress could not be drawn: bad shape/)
  assert.match(html, /Anti-hallucination today/)
  assert.match(html, /Agents/)
})

test('needs you: owner asks and quiet agents, in plain words, with Mark read and Open', () => {
  const state = baseState()
  const html = simple.renderNeedsYou(state)
  assert.match(html, /Can I run the March backfill/)
  assert.match(html, /Needs a look[\s\S]*ledger-sync[\s\S]*Silent 18m with open work/)
  assert.match(html, /data-action="open-worktree" data-id="w-ledger"/)
  assert.doesNotMatch(html, /Held:|task-guard|Defect|copy/i)
  const open = baseState()
  open.openMsgs = new Set(['mail:/work/aurora-checkout:demo'])
  assert.match(simple.renderNeedsYou(open), /It rewrites 40k ledger rows[\s\S]*Mark read/)
})

test('agents: runtime, tokens, a budget bar and the last outcome; idle folded', () => {
  const html = simple.renderAgents(baseState())
  assert.match(html, /aurora-checkout[\s\S]*1h 36m[\s\S]*412k tok[\s\S]*data-w="41"[\s\S]*2 commits/)
  assert.match(html, /ledger-sync[\s\S]*1\.2M tok[\s\S]*budget tone-warn/)
  assert.match(html, /1 idle/)
  assert.doesNotMatch(html, /docs-site/)
  assert.match(simple.renderAgents({ ...baseState(), showIdle: true }), /docs-site/)
  const named = baseState()
  named.snapshot.cards[0]!.title = 'main'
  assert.match(simple.renderAgents(named), /title="aurora-checkout · main"/)
  assert.deepEqual(simple.budgetOf(2_600_000, 1_000_000), { pct: 260, fill: 100, tone: 'bad' })
  assert.equal(simple.budgetOf(null, 1_000_000), null)
})

test('work progress: done of total from the task store, with the formula; a window without a store shows open work, not 0%', () => {
  const html = simple.renderProgress(baseState())
  assert.match(html, /aurora-checkout[\s\S]*25 of 53 done · 47%[\s\S]*Next:<\/span> Fix cart total rounding/)
  assert.match(html, /title="done ÷ \(done \+ window \+ blocked \+ backlog\)/)
  assert.match(html, /3 in progress · 15 blocked · 10 in backlog/)
  // ledger-sync has no store: open tasks and the next step, no percent
  assert.match(html, /ledger-sync[\s\S]*1 open task[\s\S]*Backfill the March exports/)
  assert.doesNotMatch(html, /ledger-sync[^<]*<\/span><span class="mono plan-pct"[^>]*>[^<]*%/)
})

test('anti-hallucination today: hook checks add up, top rules and misfires', () => {
  const html = simple.renderAh(baseState())
  assert.match(html, /48\.2k<\/span> hook checks today/)
  assert.match(html, /47\.3k[\s\S]*Passed[\s\S]*312[\s\S]*Warned[\s\S]*27[\s\S]*Blocked/)
  assert.match(html, /Plus 520 skipped and 11 timed out or failed/)
  assert.equal((html.match(/class="rule"/g) ?? []).length, 3)
  assert.match(html, /41 claims flagged/)
  assert.match(html, /1 misfire reported/)
})

test('health: a titled card, one short line per problem, opens to meters and the error lines', () => {
  const state = baseState()
  assert.equal(simple.renderHealthProblems(state), '')
  state.snapshot.engine = { ...state.snapshot.engine, breached: ['cpu', 'mem'] }
  state.snapshot.diagnostics = {
    ...state.snapshot.diagnostics,
    cpuPct: 10.86,
    cpuBudgetPct: 10,
    memMb: 179,
    memBudgetMb: 150,
    errors: [1, 2, 3, 4, 5, 6].map((i) => ({ ts: now - i * 60_000, kind: 'client_fail', code: 'engine', detail: `write: Resource temporarily unavailable (os error 35)` }))
  }
  state.snapshot.takenAt = now
  const html = simple.renderHealthProblems(state)
  assert.match(html, />Health<\/h2>/)
  assert.match(html, /CPU 10\.9\/10%/)
  assert.match(html, /Memory 179\/150 MB/)
  assert.match(html, /6 log errors in 1 h · mostly client_fail: write: Resource temporarily unavailable/)
  assert.doesNotMatch(html, /meter-head/)
  const open = simple.renderHealthProblems({ ...state, healthOpen: true })
  assert.match(open, /Memory[\s\S]*179 MB[\s\S]*of 150 MB[\s\S]*CPU/)
  assert.match(open, /class="err"[\s\S]*Resource temporarily unavailable[\s\S]*6×/)
})

test('needs you also lists unread messages to the owner, uncounted, and shows them alone when nothing asks', () => {
  const state = baseState()
  const ask = state.snapshot.inbox.find((i) => i.ownerAction)!
  state.snapshot.inbox.push({ ...ask, id: 'mail:x:note', kind: 'message', ownerAction: false, title: 'Deploy finished' })
  const html = simple.renderNeedsYou(state)
  assert.match(html, /Needs you<\/h2><span class="count count-warn">2<\/span>/)
  assert.match(html, /Messages to you <span class="count">1<\/span>[\s\S]*Deploy finished/)
  state.snapshot.inbox = state.snapshot.inbox.filter((i) => i.id === 'mail:x:note')
  state.snapshot.cards = []
  assert.match(simple.renderNeedsYou(state), /Messages to you<\/h2>[\s\S]*Deploy finished/)
})



test('health line: version when calm, update ready in amber, the headline when not', () => {
  const state = baseState()
  state.snapshot.update = { engine: null, client: null, checkedAt: null }
  assert.match(render.renderHealthLine(state.snapshot), /tone-ok[\s\S]*0\.3\.46/)
  state.snapshot.update = { engine: '0.3.47', client: null, checkedAt: 1 }
  assert.match(render.renderHealthLine(state.snapshot), /tone-warn[\s\S]*update ready/)
  state.snapshot.engine.tone = 'bad'
  state.snapshot.engine.headline = 'Engine not running'
  assert.match(render.renderHealthLine(state.snapshot), /tone-bad[\s\S]*Engine not running/)
})

test('footer shows versions and an update only when a local record says so', () => {
  const snap = demoSnapshot(now)
  snap.update = { engine: null, client: null, checkedAt: null }
  const calm = render.renderFooter(snap)
  assert.match(calm, /plugin 0\.1\.0 · engine 0\.3\.46 · client 0\.310\.0/)
  assert.doesNotMatch(calm, /update ready/)
  snap.update = { engine: '0.3.47', client: '0.311.0', checkedAt: 1 }
  const upd = render.renderFooter(snap)
  assert.match(upd, /engine update ready → 0\.3\.47/)
  assert.match(upd, /client update ready → 0\.311\.0/)
  snap.versions = { plugin: null, engine: null, client: null }
  assert.match(render.renderFooter(snap), /plugin — · engine — · client —/)
})

test('today tiles: unknown PR counts show a dash with a tooltip, a capped count shows a plus', () => {
  const snap = demoSnapshot(now)
  snap.today = { merged: null, open: null, blocks: 1000, blocksCapped: true }
  const html = render.renderToday(snap)
  assert.equal((html.match(/>—</g) ?? []).length, 2)
  assert.match(html, /title="not available"/)
  assert.match(html, />1000\+</)
  snap.today.blocksCapped = false
  assert.match(render.renderToday(snap), />1000</)
  const afkOn = render.renderToday({ ...snap, afk: { on: true, since: 1 } })
  assert.match(afkOn, /data-action="copy" data-text="ah-engine afk off"/)
  assert.match(afkOn, /agents work silently and log a digest while you&#39;re away/i)
  assert.match(render.renderToday({ ...snap, afk: { on: false, since: null } }), /data-action="copy" data-text="ah-engine afk on"/)
  assert.match(render.renderToday({ ...snap, afk: { on: null, since: null } }), /not available/)
})

test('advanced overview keeps every inbox category, agent children and the today tiles', () => {
  const state = { ...baseState(), view: 'advanced', tab: 'overview', openCards: new Set(['p-aurora']) }
  const html = render.renderApp(state)
  for (const label of ['Hold', 'Asks you', 'Defect', 'Report', 'Done']) assert.match(html, new RegExp(`>${label}<`))
  assert.match(html, /Fix the cart total rounding/)
  assert.match(html, /Guard blocks/)
  assert.match(html, /title="aurora-checkout"/)
})

test('read items leave the inbox count and hide until shown', () => {
  const state = baseState()
  state.readIds = new Set(['hold:demo1'])
  const html = render.renderInbox(state)
  assert.match(html, /Needs you <span class="count">4<\/span>/)
  assert.match(html, /Show read \(1\)/)
  assert.equal(render.visibleInbox(state).length, 4)
})

test('read-only: every setting renders its value and a command to copy, never a switch', () => {
  const html = render.renderSettingControl({ key: 'guards.mergeGate', type: 'boolean', value: true, safety: true, label: 'x' }, 'k')
  assert.match(html, /data-action="copy"/)
  assert.match(html, /ah-engine settings set guards.mergeGate false/)
  assert.doesNotMatch(html, /role="switch"/)
  const normal = render.renderSettingControl({ key: 'nudges.enabled', type: 'boolean', value: true, safety: false, label: 'Nudges' }, 'k')
  assert.doesNotMatch(normal, /role="switch"/)
  assert.match(normal, />on</)
  assert.match(normal, /ah-engine settings set nudges.enabled false/)
  const num = render.renderSettingControl({ key: 'autoHandover.pct', type: 'number', value: 90, safety: false, label: 'pct' }, 'k')
  assert.match(num, /ah-engine settings set autoHandover.pct 90/)
})

test('read-only: no rendered view holds a control that asks the worker to change anything', () => {
  const states = [baseState()]
  for (const tab of render.ADVANCED_TABS) states.push({ ...baseState(), view: 'advanced', tab: tab.id })
  for (const state of states) {
    const html = render.renderApp(state)
    assert.doesNotMatch(html, /data-action="(set|reset|afk|update|update-confirm)"/, `${state.view}/${state.tab}`)
    assert.doesNotMatch(html, /role="switch"/, `${state.view}/${state.tab}`)
  }
  const updates = render.renderApp({ ...baseState(), view: 'advanced', tab: 'updates' })
  assert.doesNotMatch(updates, /data-action="update-check"/, 'no button runs the updater')
  assert.match(updates, /data-text="ah-hook update --channel stable --force"/)
  assert.match(updates, /data-text="ah-hook update --check-release"/)
  assert.match(updates, /data-text="ah-engine update --check"/)
  assert.doesNotMatch(updates, /ah-engine update --(channel|rollback|check-release|force)/, 'those flags belong to the thin client')
})

test('advanced tabs all render', () => {
  for (const tab of render.ADVANCED_TABS) {
    const html = render.renderApp({ ...baseState(), view: 'advanced', tab: tab.id })
    assert.match(html, new RegExp(`aria-selected="true"[^>]*>${tab.label}<`))
  }
})

test('engine text is escaped', () => {
  const state = baseState()
  state.snapshot.inbox[0]!.title = '<img src=x onerror=alert(1)>'
  const html = render.renderInbox(state)
  assert.doesNotMatch(html, /<img/)
  assert.match(html, /&lt;img/)
})

test('missing engine shows the install state', () => {
  const state = baseState()
  state.snapshot.engine.health = 'missing'
  const html = render.renderApp(state)
  assert.match(html, /anti-hall is not installed/)
  assert.match(html, /Install anti-hall/)
})

test('report misfire builds a defect report command', () => {
  const cmd = render.misfireCommand({ guard: 'git', reason: "it's wrong" })
  assert.equal(cmd, `ah-engine defect report --class guard-false-positive --component git --title 'git misfire: it'\\''s wrong'`)
})

test('copied commands quote every value for a POSIX shell', () => {
  assert.equal(shq('guards.broadKill'), 'guards.broadKill')
  const nasty = `a b'c $(touch x); rm -rf ~ \`id\``
  const quoted = shq(nasty)
  assert.ok(quoted.startsWith("'") && quoted.endsWith("'"))
  // undo the quoting the way a shell does: what comes back is the value, unchanged
  assert.equal(quoted.slice(1, -1).split(`'\\''`).join("'"), nasty)
  assert.equal(shq(''), "''")
  const html = render.renderSettingControl({ key: 'x.y', type: 'string', value: "v'; reboot", state: 'ok' }, 'adv')
  assert.ok(html.includes(`data-text="ah-engine settings set x.y &#39;v&#39;\\&#39;&#39;; reboot&#39;"`), html)
})

test('stylesheet uses only Orca theme variables for colour', () => {
  const css = readFileSync(new URL('../panel/style.css', import.meta.url), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '')
  assert.doesNotMatch(css, /#[0-9a-f]{3,8}\b/i, 'no hex colours')
  assert.doesNotMatch(css, /\brgba?\(|\bhsla?\(/i, 'no rgb() or hsl() colours')
  for (const m of css.matchAll(/var\((--[a-z0-9-]+)/gi)) {
    assert.ok(/^--(orca-|bad$|warn$|good$|hair$|quiet$|surface|r$|gap$|tone$|w$)/.test(m[1]!), `unexpected variable ${m[1]}`)
  }
  assert.match(css, /prefers-reduced-motion/)
})

test('scope: the focused workspace maps to its project, by id then by name and branch', () => {
  const snap = demoSnapshot(now)
  assert.equal(scope.activeProject(snap, { workspaceId: 'w-ledger' })?.name, 'ledger-sync')
  assert.equal(scope.activeProject(snap, { workspaceId: 'other-id', displayName: 'docs-site', branch: 'main' })?.name, 'docs-site')
  assert.equal(scope.activeProject(snap, { workspaceId: 'nope', displayName: 'nope' }), null)
  assert.equal(scope.activeProject(snap, null), null)
})

test('scope: This project keeps only that project\'s cards, items, blocks, defects and tasks', () => {
  const snap = demoSnapshot(now)
  const project = scope.activeProject(snap, { workspaceId: 'w-aurora' })
  const mine = scope.scopeSnapshot(snap, project)
  assert.deepEqual(mine.cards.map((c: { project: string }) => c.project), ['aurora-checkout'])
  assert.ok(mine.inbox.every((i: { projectName: string | null; projectPath: string | null }) => i.projectName === 'aurora-checkout' || (i.projectPath ?? '').startsWith('/work/aurora-checkout')))
  assert.ok(mine.inbox.some((i: { ownerAction: boolean }) => i.ownerAction))
  assert.ok(mine.defects.every((d: { project: string }) => d.project === 'aurora-checkout'))
  assert.equal(scope.scopeSnapshot(snap, null), snap)
  // a path inside a checkout belongs to it; a sibling folder with the same prefix does not
  assert.equal(scope.pathInProject('/work/aurora-checkout/src', project), true)
  assert.equal(scope.pathInProject('/work/aurora-checkout-old', project), false)
  // blocks reach a project through its agents' session ids
  const withBlocks = { ...snap, guards: { ...snap.guards, blocks: [{ ts: now, guard: 'git', rule: '', event: '', tool: '', reason: '', repeat: 0, session: 'p-aurora', agent: '' }, { ts: now, guard: 'git', rule: '', event: '', tool: '', reason: '', repeat: 0, session: 'p-ledger', agent: '' }] } }
  const scoped = scope.scopeSnapshot(withBlocks, project)
  assert.equal(scoped.guards.blocks.length, 1)
  assert.equal(scoped.today.blocks, 1)
})

test('scope: the toggle follows focus, falls back to All with a note, and All shows every project', () => {
  const state = { ...baseState(), scope: 'project', focus: { workspaceId: 'w-ledger', branch: null, displayName: null } }
  const here = render.renderApp(state)
  assert.match(here, /aria-checked="true"[^>]*data-key="scope-project"/)
  assert.match(here, /ledger-sync/)
  assert.doesNotMatch(here, /aurora-checkout/)
  const noFocus = render.renderApp({ ...state, focus: null })
  assert.match(noFocus, /No project in focus: showing all/)
  assert.match(noFocus, /aurora-checkout/)
  const all = render.renderApp({ ...state, scope: 'all' })
  assert.match(all, /aurora-checkout/)
  assert.match(all, /ledger-sync/)
})

test('no inbox row offers a command to copy; the Simple view never shows one', () => {
  const state = { ...baseState(), view: 'advanced', tab: 'overview', openMsgs: new Set(['mail:/work/aurora-checkout:demo']) }
  const html = render.renderApp(state)
  assert.doesNotMatch(html, /Copy command|Copy report|>Copy</)
  assert.match(render.renderNotice({ view: 'advanced', notice: { message: 'afk is an owner-level verb', copy: 'ah-engine afk on' } }), /owner-level verb[\s\S]*Run in terminal/)
  // the Simple view never shows a command to copy
  assert.doesNotMatch(render.renderNotice({ view: 'simple', notice: { message: 'afk is an owner-level verb', copy: 'ah-engine afk on' } }), /Run in terminal|data-action="copy"/)
  assert.doesNotMatch(render.renderApp({ ...baseState(), openMsgs: new Set(['mail:/work/aurora-checkout:demo']) }), /data-action="copy"/)
})

test('agent rows: titles not slugs, needs-a-look first, idle folded', () => {
  const snap = busySnapshot(now)
  const state = { ...baseState(), snapshot: snap, scope: 'project', focus: { workspaceId: 'w-sc-0', branch: null, displayName: null } }
  const html = simple.renderAgents({ ...state, project: scope.effectiveProject(state), snapshot: scope.scopeSnapshot(snap, scope.effectiveProject(state)) })
  assert.match(html, /iPhone Duo adaptation: vertical side-by-side layout/)
  assert.doesNotMatch(html, /fl-harbor-app-iphone-duo/)
  assert.ok(html.indexOf('Needs a look') < html.indexOf('Compact the tab header'))
  assert.match(html, /4 idle/)
  assert.doesNotMatch(html, /Restore friends grid/)
  assert.equal((html.match(/class="agent-state"/g) ?? []).length, 5, 'every visible row has its own status')
})

test('project scope: the needs-you count matches the filter, and engine health stays global', () => {
  const snap = busySnapshot(now)
  snap.inbox.push({ ...snap.inbox[0]!, id: 'mail:/work/other:x', projectPath: '/work/other', projectName: 'other', title: 'Other project asks' })
  snap.diagnostics = { ...snap.diagnostics, memMb: 179, memBudgetMb: 150 }
  const state = { ...baseState(), snapshot: snap, scope: 'project', focus: { workspaceId: 'w-sc-0', branch: null, displayName: null } }
  const mine = render.renderApp(state)
  // two asks and one quiet agent in this project
  assert.match(mine, /Needs you<\/h2><span class="count count-warn">3<\/span>/)
  assert.doesNotMatch(mine, /Other project asks/)
  assert.match(mine, /Memory 179\/150 MB/)
  const all = render.renderApp({ ...state, scope: 'all' })
  assert.match(all, /Needs you<\/h2><span class="count count-warn">4<\/span>/)
})

test('a snapshot missing whole lists (an out-of-step worker) never blanks the panel', () => {
  const snap = demoSnapshot(now) as unknown as Record<string, unknown>
  for (const key of ['cards', 'inbox', 'defects', 'dogfood', 'guards', 'tasks', 'diagnostics', 'settings', 'quick']) delete snap[key]
  for (const view of ['simple', 'advanced']) {
    for (const scopeName of ['all', 'project']) {
      const html = render.renderApp({ ...baseState(), snapshot: snap, view, scope: scopeName, focus: { workspaceId: 'w-aurora', branch: null, displayName: null } })
      assert.match(html, /anti-hall/)
      assert.match(html, /class="body"/)
    }
  }
})

test('messages to you: the last day only, markdown stripped, and one Mark all read per checkout', () => {
  const state = baseState()
  const ask = state.snapshot.inbox.find((i) => i.ownerAction)!
  state.snapshot.cards = []
  state.snapshot.inbox = [
    { ...ask, id: 'm1', kind: 'message', ownerAction: false, title: '**Splash workspace:** yes, `ready`', seq: 10, ts: now - 60_000 },
    { ...ask, id: 'm2', kind: 'message', ownerAction: false, title: 'old note', seq: 4, ts: now - 3 * 86_400_000 }
  ]
  const html = simple.renderNeedsYou(state)
  assert.match(html, /Splash workspace: yes, ready/)
  assert.doesNotMatch(html, /\*\*|`|old note/)
  assert.match(html, /data-action="mail-ack-all"/)
  assert.deepEqual(simple.ackPlan(state.snapshot.inbox), [{ projectPath: '/work/aurora-checkout', through: 10, ids: ['m1', 'm2'] }])
})

test('Live tab: five sections, each with its own data', () => {
  const state = baseState()
  state.view = 'advanced'
  state.tab = 'live'
  const html = render.renderApp(state)
  for (const h of ['h-sessions', 'h-livedefects', 'h-prs', 'h-machine', 'h-rules']) assert.match(html, new RegExp(h), h)
  assert.match(html, /context ~82%/)
  assert.match(html, /context 41%/)
  assert.match(html, /Checkout totals fixed/)
  assert.match(html, /No handover written yet/)
  assert.match(html, /1 failing · 1 running/)
  assert.match(html, /local GitHub cache/)
  assert.match(html, /162\.0 GB/)
  assert.match(html, /Free memory<\/span><span class="mono">58%/)
  assert.match(html, /task-guard[\s\S]*1\.1k/)
  assert.match(html, /Misfires/)
})

test('Live tab: a missing or throwing source leaves one line and the other sections drawn', () => {
  const state = baseState()
  state.view = 'advanced'
  state.tab = 'live'
  const snap = state.snapshot as unknown as { insight: Record<string, unknown> }
  snap.insight = { sessions: null, prs: null, machine: null, rules: { get top(): never { throw new Error('bad rules') } } }
  const html = render.renderApp(state)
  assert.match(html, /Not available: the engine listed no live sessions/)
  assert.match(html, /Not available: the engine has no local GitHub cache yet/)
  assert.match(html, /Not available: no process-watch report/)
  assert.match(html, /Rules could not be drawn: bad rules/)
  assert.match(html, /h-livedefects/, 'defects still draw from the defect store')
  // a snapshot from an older worker, with no insight at all
  delete (state.snapshot as unknown as { insight?: unknown }).insight
  assert.doesNotMatch(render.renderApp(state), /could not be drawn/)
})

test('Live tab: sessions follow the project scope; context over 80% is flagged; stale readings dimmed', () => {
  const state = baseState()
  state.view = 'advanced'
  state.tab = 'live'
  const snap = state.snapshot
  const project = { id: 'p', name: 'ledger-sync', paths: ['/work/ledger-sync'], names: ['ledger-sync'] }
  const scoped = scope.scopeSnapshot(snap, project)
  assert.equal(scoped.insight.sessions.length, 1)
  assert.equal(scoped.insight.prs.length, 1)
  const html = live.renderSessions(snap, now)
  assert.match(html, /class="meter over"/, '82% is flagged')
  const old = { ...snap.insight!.sessions![0]!, contextAt: now - 3 * 3_600_000 }
  const dim = live.renderSessions({ ...snap, insight: { ...snap.insight, sessions: [old] } }, now)
  assert.match(dim, /class="meter over stale"/)
  assert.match(dim, /82% · 3h ago/)
})

test('mesh view: live box with its title, ended boxes folded, no reply owed on an archived one, owner split', () => {
  const state = { ...baseState(), view: 'advanced', tab: 'mesh', meshEnded: {} as Record<string, boolean> }
  const html = render.renderMesh(state) as string
  assert.match(html, /cart-rounding/)
  assert.match(html, /reply owed/)
  assert.match(html, /Ended or stale agents \(1\)/)
  assert.ok(!html.includes('legacy-import'), 'the folded box is hidden until opened')
  assert.match(html, /1 needs you/)
  assert.match(html, /2 audit notes \(info\)/)
  const open = render.renderMesh({ ...state, meshEnded: { 'aurora-checkout': true } }) as string
  assert.match(open, /legacy-import/)
  assert.equal((open.match(/reply owed/g) ?? []).length, 1, 'the archived box owes no reply even with needsReply stored')
  const long = structuredClone(state.snapshot)
  long.mesh.projects[0]!.boxes[0]!.label = 'x'.repeat(80)
  const cut = render.renderMesh({ ...state, snapshot: long }) as string
  assert.match(cut, /x{43}…/)
})
