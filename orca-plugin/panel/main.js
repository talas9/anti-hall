// The panel page: keeps the state, asks the worker for snapshots, draws with render.js and
// handles clicks and keys. It is read-only: a change to anti-hall is a command the person copies.
// UI state (view, read marks) lives in the plugin's own storage, never in the engine.
import { ADVANCED_TABS, renderApp } from './render.js'

const app = document.getElementById('app')
const orca = window.orca

const state = {
  snapshot: null,
  error: null,
  busy: false,
  toast: '',
  view: 'simple',
  tab: 'overview',
  scope: 'project',
  focus: null,
  quickOpen: false,
  meshEnded: {},
  openMsgs: new Set(),
  showIdle: false,
  healthOpen: false,
  notice: null,
  updateBusy: null,
  updateResult: null,
  guardWindow: '1h',
  readIds: new Set(),
  showRead: false,
  openCards: new Set(),
  filters: { status: '', project: '', cls: '', check: '' },
  settingsQuery: '',
  changedOnly: false,
  now: Date.now()
}

const REFRESH_MS = 30_000
const EVENT_DEBOUNCE_MS = 2_500
let toastTimer = null
let eventTimer = null


// ---- storage (UI state only) ---------------------------------------------------------------------

async function loadUi() {
  try {
    const [view, ids, focus, scope, tab] = await Promise.all([orca.storage.get('view'), orca.storage.get('readIds'), orca.storage.get('focus'), orca.storage.get('scope'), orca.storage.get('tab')])
    if (typeof tab === 'string' && ADVANCED_TABS.some((t) => t.id === tab)) state.tab = tab
    if (scope === 'project' || scope === 'all') state.scope = scope
    if (view === 'simple' || view === 'advanced') state.view = view
    if (Array.isArray(ids)) state.readIds = new Set(ids.filter((x) => typeof x === 'string'))
    if (focus === 'inbox') {
      state.view = 'simple'
      await orca.storage.delete('focus')
      requestAnimationFrame(() => document.getElementById('inbox')?.scrollIntoView({ block: 'start' }))
    }
  } catch {
    // no storage: defaults
  }
}

function saveReadIds() {
  // keep the newest 500 marks so the list never grows without bound
  const ids = [...state.readIds].slice(-500)
  orca.storage.set('readIds', ids).catch(() => {})
}

// ---- drawing -------------------------------------------------------------------------------------

function draw() {
  state.now = Date.now()
  const focusKey = document.activeElement?.getAttribute?.('data-key')
  const caret = document.activeElement?.selectionStart ?? null
  app.innerHTML = renderApp(state)
  for (const el of app.querySelectorAll('[data-w]')) el.style.setProperty('--w', `${el.getAttribute('data-w')}%`)
  if (focusKey) {
    const el = app.querySelector(`[data-key="${CSS.escape(focusKey)}"]`)
    if (el) {
      el.focus({ preventScroll: true })
      if (caret !== null && typeof el.setSelectionRange === 'function') el.setSelectionRange(caret, caret)
    }
  }
}

function toast(message) {
  state.toast = message
  draw()
  clearTimeout(toastTimer)
  toastTimer = setTimeout(() => {
    state.toast = ''
    draw()
  }, 2600)
}

// ---- data ----------------------------------------------------------------------------------------

async function refresh(fresh = false) {
  state.busy = true
  draw()
  try {
    state.snapshot = await orca.plugin.request('snapshot.get', { fresh }, { timeoutMs: 90_000 })
    state.error = null
  } catch (error) {
    state.error = error?.message || String(error)
  } finally {
    state.busy = false
    draw()
  }
}

function soon() {
  clearTimeout(eventTimer)
  eventTimer = setTimeout(() => void refresh(false), EVENT_DEBOUNCE_MS)
}

// ---- actions -------------------------------------------------------------------------------------

async function copy(text) {
  try {
    await navigator.clipboard.writeText(text)
    toast('Copied')
    return
  } catch {
    // clipboard API refused in this frame: fall back to a selection copy
  }
  const area = document.createElement('textarea')
  area.value = text
  area.setAttribute('readonly', '')
  area.className = 'offscreen'
  document.body.appendChild(area)
  area.select()
  const ok = document.execCommand('copy')
  area.remove()
  toast(ok ? 'Copied' : `Copy this: ${text}`)
}

/** The release check, on a click. It changes nothing; every other update is a command to copy. */
async function runCheck() {
  state.updateBusy = 'check'
  state.updateResult = null
  draw()
  try {
    state.updateResult = await orca.plugin.request('update.check', undefined, { timeoutMs: 60_000 })
  } catch (error) {
    state.updateResult = { ok: false, action: 'check', message: error?.message || 'The check did not answer' }
  } finally {
    state.updateBusy = null
    draw()
  }
  await refresh(true)
}

const actions = {
  'toggle-msg'(el) {
    const id = el.dataset.id
    if (state.openMsgs.has(id)) state.openMsgs.delete(id)
    else state.openMsgs.add(id)
    draw()
  },
  'toggle-health'() {
    state.healthOpen = !state.healthOpen
    draw()
  },
  'goto-tab'(el) {
    state.view = 'advanced'
    state.tab = el.dataset.value
    orca.storage.set('view', state.view).catch(() => {})
    draw()
  },
  'toggle-idle'() {
    state.showIdle = !state.showIdle
    draw()
  },
  'dismiss-notice'() {
    state.notice = null
    draw()
  },
  'mail-ack'(el) {
    // a read mark kept in this panel's own storage only: the engine's mailbox is never changed
    state.readIds.add(el.dataset.id)
    saveReadIds()
    draw()
  },
  'mail-ack-all'(el) {
    let plan = []
    try {
      plan = JSON.parse(el.dataset.acks || '[]')
    } catch {
      plan = []
    }
    for (const p of plan) for (const id of p.ids ?? []) state.readIds.add(id)
    saveReadIds()
    draw()
  },
  'update-check'() {
    void runCheck()
  },
  'goto-updates'() {
    state.view = 'advanced'
    state.tab = 'updates'
    orca.storage.set('view', state.view).catch(() => {})
    draw()
  },
  view(el) {
    state.view = el.dataset.value
    orca.storage.set('view', state.view).catch(() => {})
    draw()
  },
  scope(el) {
    state.scope = el.dataset.value
    orca.storage.set('scope', state.scope).catch(() => {})
    draw()
  },
  'toggle-quick'() {
    state.quickOpen = !state.quickOpen
    draw()
  },
  'toggle-mesh-ended'(el) {
    state.meshEnded = { ...state.meshEnded, [el.dataset.id]: !state.meshEnded[el.dataset.id] }
    draw()
  },
  'goto-advanced'() {
    state.view = 'advanced'
    state.tab = 'overview'
    orca.storage.set('view', state.view).catch(() => {})
    draw()
  },
  tab(el) {
    state.tab = el.dataset.value
    orca.storage.set('tab', state.tab).catch(() => {})
    draw()
  },
  'guard-window'(el) {
    state.guardWindow = el.dataset.value
    draw()
  },
  refresh() {
    void refresh(true)
  },
  copy(el) {
    void copy(el.dataset.text)
  },
  'toggle-read'(el) {
    const id = el.dataset.id
    if (state.readIds.has(id)) state.readIds.delete(id)
    else state.readIds.add(id)
    saveReadIds()
    draw()
  },
  'show-read'() {
    state.showRead = !state.showRead
    draw()
  },
  'toggle-card'(el) {
    const id = el.dataset.id
    if (state.openCards.has(id)) state.openCards.delete(id)
    else state.openCards.add(id)
    draw()
  },
  async 'open-worktree'(el) {
    try {
      await orca.plugin.request('worktree.open', { workspaceId: el.dataset.id })
    } catch (error) {
      toast(error?.message || 'Could not open the worktree')
    }
  },
  async link(el) {
    try {
      await orca.shell?.openExternal(el.dataset.url)
    } catch {
      void copy(el.dataset.url)
    }
  },
  async demo() {
    try {
      await orca.settings.set('demo', true)
    } catch {
      toast('Turn on sample data in the plugin settings')
    }
  }
}

app.addEventListener('click', (event) => {
  const el = event.target.closest('[data-action]')
  if (!el || el.tagName === 'SELECT' || el.tagName === 'INPUT') return
  const run = actions[el.dataset.action]
  if (run) run(el)
})

app.addEventListener('change', (event) => {
  const el = event.target
  if (el.dataset.action === 'filter') {
    state.filters[el.dataset.filter] = el.value
    draw()
  } else if (el.dataset.action === 'changed-only') {
    state.changedOnly = el.checked
    draw()
  }
})

app.addEventListener('input', (event) => {
  const el = event.target
  if (el.dataset.action === 'settings-search') {
    state.settingsQuery = el.value
    draw()
  }
})

/** Arrow keys move within a tab list or a segmented control, as their ARIA roles promise. */
app.addEventListener('keydown', (event) => {
  const el = event.target
  const group = el.closest?.('[role="tablist"], [role="radiogroup"]')
  if (!group || !['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return
  const items = [...group.querySelectorAll('[role="tab"], [role="radio"]')]
  const i = items.indexOf(el)
  if (i < 0) return
  event.preventDefault()
  const next = event.key === 'Home' ? 0 : event.key === 'End' ? items.length - 1 : (i + (event.key === 'ArrowRight' ? 1 : -1) + items.length) % items.length
  items[next].click()
  app.querySelector(`[data-key="${CSS.escape(items[next].dataset.key)}"]`)?.focus()
})

// ---- focus (the panel follows the workspace in focus, like the file tree and git view) ----------

function setFocus(context) {
  state.focus = context && typeof context === 'object' ? { workspaceId: context.workspaceId ?? null, branch: context.branch ?? null, displayName: context.displayName ?? null } : null
  draw()
}

async function followFocus() {
  try {
    setFocus(await orca.host.call('workspace.readContext', {}))
  } catch {
    // no workspace:read: the panel stays on All
  }
  try {
    // workspace.changed fires when the focused workspace changes, so there is no polling
    orca.on('workspace.changed', (payload) => setFocus(payload?.context ?? null))
  } catch {
    // not granted: the focus read above is all there is
  }
}

// ---- start ---------------------------------------------------------------------------------------

async function start() {
  draw()
  await loadUi()
  draw()
  void followFocus()
  await refresh(false)
  orca.plugin.on('pulse.changed', () => soon())
  for (const event of ['agent.status.changed', 'workspace.changed', 'workspace.created', 'workspace.removed']) {
    try {
      orca.on(event, () => soon())
    } catch {
      // not granted: the slow poll still refreshes
    }
  }
  // a deep link (ui.show) sets the view and tab while the panel is open
  try {
    orca.storage.onDidChange(async ({ key }) => {
      if (key !== 'view' && key !== 'tab') return
      try {
        const [view, tab] = await Promise.all([orca.storage.get('view'), orca.storage.get('tab')])
        if (view === 'simple' || view === 'advanced') state.view = view
        if (typeof tab === 'string' && ADVANCED_TABS.some((t) => t.id === tab)) state.tab = tab
        draw()
      } catch {
        // storage unavailable
      }
    })
  } catch {
    // no change events: the view applies on the next open
  }
  orca.settings.onDidChange(() => void refresh(true))
  orca.on('theme', () => draw())
  setInterval(() => {
    if (document.visibilityState !== 'hidden') void refresh(false)
  }, REFRESH_MS)
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible') soon()
  })
}

void start()
