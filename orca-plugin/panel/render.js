// Pure render functions: (state) -> HTML string. Every value from the engine passes through esc().
// main.js owns the DOM, events and Orca calls; this file has none, so it runs in Node tests too.
import { ago, agoMs, clock, compact, esc, plural, shortVersion } from './format.js'
import { effectiveProject, scopeSnapshot } from './scope.js'
import { renderLive } from './live.js'
import { renderAgents, renderAh, renderHealthProblems, renderNeedsYou, renderProgress, renderToggles, safe, needsItems, healthProblems } from './simple.js'

export const ADVANCED_TABS = [
  { id: 'overview', label: 'Overview' },
  { id: 'live', label: 'Live' },
  { id: 'updates', label: 'Updates' },
  { id: 'guards', label: 'Guards' },
  { id: 'defects', label: 'Defects' },
  { id: 'health', label: 'Engine health' },
  { id: 'mesh', label: 'Mesh' },
  { id: 'tasks', label: 'Tasks' },
  { id: 'settings', label: 'Settings' }
]

const KIND_LABEL = { hold: 'Hold', consent: 'Asks you', message: 'Message', defect: 'Defect', dogfood: 'Report', 'done-worktree': 'Done' }
const CARD_LABEL = { working: 'Working', idle: 'Idle', stuck: 'Needs a look', 'done-unarchived': 'Done · not archived' }
const TONE_WORD = { ok: 'Healthy', warn: 'Attention', bad: 'Down' }

/** A count that is a floor when the list behind it was cut short: "200+". */
export function countText(n, partial) {
  return `${n}${partial ? '+' : ''}`
}

/** "Showing 40 of 123" under a list this panel trims; empty when it all fits. */
export function moreNote(total, shown, partial = false) {
  return total > shown || partial ? `<p class="fine more-note">Showing ${shown} of ${countText(total, partial)}</p>` : ''
}

const INSTALL_URL = 'https://github.com/talas9/anti-hall'

// ---- shell -------------------------------------------------------------------------------------

export function renderApp(state) {
  const snap = state.snapshot
  const project = snap ? effectiveProject(state) : null
  let scoped = snap
  try {
    scoped = project ? scopeSnapshot(snap, project) : snap
  } catch {
    // a snapshot from an out-of-step worker: show everything rather than nothing
  }
  const view = { ...state, project, snapshot: scoped }
  const ready = snap && snap.engine.health !== 'missing'
  return `
    ${renderHeader(state)}
    ${renderNotice(state)}
    <main class="body" id="main">
      ${state.error && !snap ? renderError(state.error) : ''}
      ${!snap && !state.error ? renderLoading() : ''}
      ${snap && snap.engine.health === 'missing' ? renderMissing(snap) : ''}
      ${ready ? safe('The panel', () => (state.view === 'advanced' ? renderAdvanced(view) : renderSimple(view))) : ''}
    </main>
    ${ready ? renderFooter(snap) : ''}
    <div class="toast" role="status" aria-live="polite">${state.toast ? esc(state.toast) : ''}</div>`
}

/** A refusal or failure from a click, in the engine's own words, with the command as a last resort. */
export function renderNotice(state) {
  const n = state.notice
  if (!n) return ''
  return `<div class="notice" role="alert"><p class="notice-text">${esc(n.message)}</p><div class="notice-actions">${n.copy && state.view === 'advanced' ? `<button type="button" class="btn small" data-action="copy" data-text="${esc(n.copy)}" data-key="notice-copy" title="${esc(n.copy)}">Run in terminal</button>` : ''}<button type="button" class="btn small ghost" data-action="dismiss-notice" data-key="notice-dismiss">Dismiss</button></div></div>`
}

export function renderHeader(state) {
  const snap = state.snapshot
  const simple = state.view !== 'advanced'
  const ready = snap && snap.engine.health !== 'missing'
  return `
  <header class="top">
    <div class="top-row">
      <div class="brand">
        <svg class="mark" viewBox="0 0 24 24" aria-hidden="true"><path d="M11.5 14a3.5 3.5 0 1 1-7 0a3.5 3.5 0 1 1 7 0 M11.5 10.5v7 M14.5 5v12.5 M14.5 12.5a3 3 0 0 1 6 0v5"/></svg>
        <span class="name">anti-hall</span>
        ${snap?.mode === 'demo' ? '<span class="tag">Sample data</span>' : ''}
      </div>
      <button type="button" class="icon-btn${state.busy ? ' spinning' : ''}" data-action="refresh" data-key="refresh" aria-label="Refresh" title="Refresh">
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M20 11a8 8 0 1 0-2.3 5.7 M20 4v7h-7"/></svg>
      </button>
    </div>
    <div class="top-controls">
      ${ready ? renderScopeToggle(state) : ''}
      <div class="seg" role="radiogroup" aria-label="View">
        <button type="button" role="radio" aria-checked="${simple}" data-action="view" data-value="simple" data-key="view-simple" tabindex="${simple ? 0 : -1}">Simple</button>
        <button type="button" role="radio" aria-checked="${!simple}" data-action="view" data-value="advanced" data-key="view-advanced" tabindex="${simple ? -1 : 0}">Advanced</button>
      </div>
    </div>
  </header>`
}

export function renderScopeToggle(state) {
  const project = effectiveProject(state)
  const here = state.scope === 'project'
  const title = here ? (project ? `Showing ${project.name}, the project in focus` : 'No project in focus: showing all') : 'Showing every project'
  return `<div class="seg" role="radiogroup" aria-label="Scope" title="${esc(title)}">
        <button type="button" role="radio" aria-checked="${here}" data-action="scope" data-value="project" data-key="scope-project" tabindex="${here ? 0 : -1}">Project</button>
        <button type="button" role="radio" aria-checked="${!here}" data-action="scope" data-value="all" data-key="scope-all" tabindex="${here ? -1 : 0}">All</button>
      </div>`
}

function renderLoading() {
  return `<div class="placeholder" aria-busy="true"><div class="skeleton"></div><div class="skeleton short"></div><div class="skeleton"></div><p class="muted">Reading anti-hall…</p></div>`
}

function renderError(message) {
  return `<section class="empty"><h2>Could not read anti-hall</h2><p class="muted">${esc(message)}</p>
    <button type="button" class="btn" data-action="refresh" data-key="retry">Try again</button></section>`
}

export function renderMissing(snap) {
  return `
  <section class="empty missing">
    <svg class="mark big" viewBox="0 0 24 24" aria-hidden="true"><path d="M11.5 14a3.5 3.5 0 1 1-7 0a3.5 3.5 0 1 1 7 0 M11.5 10.5v7 M14.5 5v12.5 M14.5 12.5a3 3 0 0 1 6 0v5"/></svg>
    <h2>anti-hall is not installed</h2>
    <p class="muted">This panel shows what the anti-hall engine on this computer is doing. It found no engine at the path in its settings.</p>
    <div class="row-actions">
      <button type="button" class="btn primary" data-action="link" data-url="${INSTALL_URL}" data-key="install">Install anti-hall</button>
      <button type="button" class="btn" data-action="demo" data-key="try-demo">Try with sample data</button>
    </div>
    <p class="fine">Installed somewhere else? Set its path in Settings → Plugins → anti-hall.</p>
  </section>`
}

// ---- simple view -------------------------------------------------------------------------------

/** What the owner tracks, in order: Needs you, Agents, Work progress, Anti-hallucination today,
 *  Health (problems only) and the switches. Each widget hides when empty and draws on its own. */
export function renderSimple(state) {
  const snap = state.snapshot
  const parts = [
    safe('Needs you', () => renderNeedsYou(state)),
    safe('Agents', () => renderAgents(state)),
    safe('Work progress', () => renderProgress(state)),
    safe('Anti-hallucination today', () => renderAh(state)),
    safe('Health', () => renderHealthProblems(state))
  ]
  const calm = safe('Status', () => (needsItems(state).total === 0 && healthProblems(snap).length === 0 ? renderCalmLine(snap) : ''))
  return `
    ${renderScopeNote(state)}
    ${calm}
    ${parts.join('')}
    ${safe('Switches', () => renderToggles(snap, afkState, autoUpdateState, autoUpdateValue))}`
}

/** One quiet line when nothing waits on the owner and the engine is fine. */
export function renderCalmLine(snap) {
  const upd = updateReady(snap)
  return `<p class="health-simple tone-${upd ? 'warn' : 'ok'}"><span class="dot" aria-hidden="true"></span><span class="hs-text">Nothing needs you <span class="muted">· engine ${esc(shortVersion(snap.engine.version))}${upd ? ' · update ready' : ''}</span></span></p>`
}

function renderScopeNote(state) {
  if (state.scope !== 'project' || state.project) return ''
  return `<p class="fine scope-note">No project in focus: showing all.</p>`
}

export function updateReady(snap) {
  const u = snap.update
  return !!(u && (u.engine || u.client))
}

/** Engine health is global, so the line says "Engine" and never the project in scope. */
export function engineShort(e) {
  if (e.breached?.length) return `over ${e.breached.map((b) => (b === 'mem' ? 'memory' : b)).join(' and ')} budget`
  return String(e.headline || '').replace(/^Running, (\w)/, (m, c) => c.toLowerCase())
}

export function renderHealthLine(snap) {
  const e = snap.engine
  const upd = updateReady(snap)
  const tone = e.tone === 'ok' && upd ? 'warn' : e.tone
  const text = e.tone === 'ok' ? `${esc(shortVersion(e.version))}${upd ? ' · update ready' : ''}` : esc(engineShort(e))
  return `<p class="health-simple tone-${tone}" title="${esc(e.headline)}"><span class="dot" aria-hidden="true"></span><span class="hs-text"><span class="hs-name">Engine</span><span class="sr"> ${TONE_WORD[tone]}:</span> ${text}</span></p>`
}

const NEEDS_LIMIT = 3

/** Only what waits on the owner personally: owner-mailbox messages that ask something. */
export function renderNeedsSimple(state) {
  const items = state.snapshot.inbox.filter((i) => i.ownerAction && !state.readIds.has(i.id))
  if (!items.length) return `<p class="calm quiet">Nothing needs you</p>`
  const shown = items.slice(0, NEEDS_LIMIT)
  const more = items.length - shown.length
  return `<section class="block inbox-block" aria-labelledby="h-inbox" id="inbox">
    <div class="block-head"><h2 id="h-inbox">Needs you <span class="count">${items.length}</span></h2></div>
    <ul class="inbox">${shown.map((i) => renderInboxRow(i, state)).join('')}</ul>
    ${more > 0 ? `<button type="button" class="link small" data-action="goto-advanced" data-key="needs-more">${more} more in Advanced</button>` : ''}
  </section>`
}

/** Project rows for the Simple view: one line per project with live agents, in All scope; each
 *  Primary of the focused project, in This project scope. Children are Advanced-only. */
export function projectRows(cards) {
  const by = new Map()
  for (const c of cards) {
    if (c.card === 'done-unarchived') continue
    const r = by.get(c.project) ?? { name: c.project, working: 0, idle: 0, stuck: 0 }
    if (c.card === 'stuck') r.stuck += 1
    else if (c.card === 'working') r.working += 1
    else r.idle += 1
    by.set(c.project, r)
  }
  return [...by.values()].sort((a, b) => b.stuck - a.stuck || b.working - a.working || a.name.localeCompare(b.name))
}

const cardName = (c) => c.title || c.project
const CARD_ORDER = { stuck: 0, working: 1, idle: 2, 'done-unarchived': 3 }

export function sortCards(cards) {
  return [...cards].sort((a, b) => (CARD_ORDER[a.card] ?? 9) - (CARD_ORDER[b.card] ?? 9) || (a.ageS ?? 1e12) - (b.ageS ?? 1e12))
}

function agentRow(name, status, extra = '') {
  return `<li class="agent-row${extra}"><span class="agent-name" title="${esc(name)}">${esc(name)}</span>${status}</li>`
}

/** Needs-a-look first, then working; idle rows fold into "N idle". Names are Orca's titles; the
 *  status is its own column and never shrinks. */
export function renderAgentRows(state) {
  const cards = sortCards(state.snapshot.cards.filter((c) => c.card !== 'done-unarchived'))
  const scope = state.project ? `<span class="count">${esc(state.project.name)}</span>` : ''
  const head = `<div class="block-head"><h2 id="h-agents">Agents ${scope}</h2></div>`
  if (!cards.length) return `<section class="block agents" aria-labelledby="h-agents">${head}<p class="calm">${state.project ? 'No agent runs in this project' : 'No agents running'}</p></section>`
  const live = cards.filter((c) => c.card === 'stuck' || c.card === 'working')
  const idle = cards.filter((c) => c.card === 'idle')
  const liveRows = state.project
    ? live.map((c) => agentRow(cardName(c), `<span class="agent-status">${c.card === 'stuck' ? '<span class="look">needs a look</span>' : 'Working'}</span>`, c.card === 'stuck' ? ' is-stuck' : ''))
    : projectRows(live).map((r) => agentRow(r.name, `<span class="agent-status">${r.stuck ? '<span class="look">needs a look</span>' : `${r.working} working`}</span>`, r.stuck ? ' is-stuck' : ''))
  const open = state.showIdle === true
  const idleRows = open ? idle.map((c) => agentRow(cardName(c), '<span class="agent-status">Idle</span>', ' is-idle')) : []
  const fold = idle.length
    ? `<button type="button" class="link agent-idle" data-action="toggle-idle" data-key="toggle-idle" aria-expanded="${open}">${idle.length} idle</button>`
    : ''
  return `<section class="block agents" aria-labelledby="h-agents">${head}
    ${liveRows.length || idleRows.length ? `<ul class="agent-rows">${liveRows.join('')}${idleRows.join('')}</ul>` : ''}
    ${fold}</section>`
}

export function renderQuickFold(state) {
  const open = state.quickOpen === true
  return `<section class="block fold" aria-labelledby="h-quick">
    <button type="button" class="fold-head" data-action="toggle-quick" data-key="toggle-quick" aria-expanded="${open}" aria-controls="quick-body"><span id="h-quick">Settings</span><span class="chev" aria-hidden="true">${open ? '−' : '+'}</span></button>
    ${open ? `<div id="quick-body">${renderQuickRows(state.snapshot)}</div>` : ''}
  </section>`
}

/** The footer: versions, and "update ready" only where a local record says so (never a guess). */
export function renderFooter(snap) {
  const v = snap.versions ?? {}
  const u = snap.update ?? {}
  const part = (label, value) => `${label} ${esc(value ?? '—')}`
  const notes = [u.engine ? `engine update ready → ${esc(u.engine)}` : '', u.client ? `client update ready → ${esc(u.client)}` : ''].filter(Boolean)
  return `<footer class="foot"><p class="fine">${part('plugin', v.plugin)} · ${part('engine', v.engine)} · ${part('client', v.client)}</p>${notes.length ? `<p class="fine update">${notes.join(' · ')}</p>` : ''}</footer>`
}

export function renderHealth(snap) {
  const e = snap.engine
  const version = shortVersion(e.version)
  const step = e.inStep === true ? 'in step with plugin ' + esc(shortVersion(e.pluginVersion)) : e.inStep === false ? 'version mismatch with its plugin' : 'plugin match unknown'
  return `
  <section class="health" aria-label="Engine health">
    <div class="pill tone-${e.tone}" title="${esc(e.headline)}">
      <span class="dot" aria-hidden="true"></span>
      <span class="pill-word">${TONE_WORD[e.tone]}</span>
      <span class="pill-sep" aria-hidden="true"></span>
      <span class="mono">${esc(version)}</span>
    </div>
    <p class="health-line">${esc(e.headline)}${e.uptimeS ? ` · up ${ago(e.uptimeS)}` : ''}</p>
    <p class="health-line muted">${step} · latest release: <span title="No read-only offline engine verb reports the newest release">not available</span></p>
  </section>`
}

export function visibleInbox(state) {
  const items = state.snapshot?.inbox ?? []
  return state.showRead ? items : items.filter((i) => !state.readIds.has(i.id))
}

/** One inbox row: a button that opens the full message (or details) inline. Reading never marks
 *  anything read; "Mark read" does, in this panel only (the engine's mailbox is never changed). */
export function renderInboxRow(item, state) {
  const read = state.readIds.has(item.id)
  const open = state.openMsgs?.has(item.id) === true
  const label = KIND_LABEL[item.kind] ?? item.kind
  const worktree = item.action?.type === 'open' ? `<button type="button" class="btn small" data-action="open-worktree" data-id="${esc(item.action.workspaceId)}" data-key="act-${esc(item.id)}">${esc(item.action.label)}</button>` : ''
  const mark =
    item.kind === 'consent' || item.kind === 'message'
      ? `<button type="button" class="btn small" data-action="mail-ack" data-id="${esc(item.id)}" data-project="${esc(item.projectPath ?? '')}" data-seq="${esc(item.seq ?? '')}" data-key="ack-${esc(item.id)}">Mark read</button>`
      : `<button type="button" class="btn small ghost" data-action="toggle-read" data-id="${esc(item.id)}" data-key="read-${esc(item.id)}" aria-pressed="${read}">${read ? 'Mark unread' : 'Mark read'}</button>`
  const ask = item.kind === 'consent' ? '<p class="inbox-ask">This asks you something. Answer it in your chat with that agent.</p>' : ''
  return `
  <li class="inbox-item kind-${esc(item.kind)}${read ? ' is-read' : ''}${open ? ' is-open' : ''}">
    <button type="button" class="inbox-toggle" data-action="toggle-msg" data-id="${esc(item.id)}" data-key="msg-${esc(item.id)}" aria-expanded="${open}">
      <span class="inbox-kind">${esc(label)}</span>
      <span class="inbox-title" title="${esc(item.title)}">${esc(item.title)}</span>
      <span class="inbox-meta">${esc(item.detail)}${item.ts ? ` · ${agoMs(item.ts, state.now)} ago` : ''}</span>
    </button>
    ${open ? `<div class="inbox-body"><pre class="inbox-full">${esc(item.body)}</pre>${ask}<div class="inbox-actions">${worktree}${mark}</div></div>` : ''}
  </li>`
}

export function renderInbox(state) {
  const all = state.snapshot.inbox
  const unread = all.filter((i) => !state.readIds.has(i.id))
  const items = visibleInbox(state)
  const readCount = all.length - unread.length
  return `
  <section class="block inbox-block" aria-labelledby="h-inbox" id="inbox">
    <div class="block-head">
      <h2 id="h-inbox">Needs you <span class="count">${countText(unread.length, state.snapshot.partial?.inbox)}</span></h2>
      ${readCount ? `<button type="button" class="link" data-action="show-read" data-key="show-read" aria-pressed="${state.showRead}">${state.showRead ? 'Hide read' : `Show read (${readCount})`}</button>` : ''}
    </div>
    ${items.length ? `<ul class="inbox">${items.map((i) => renderInboxRow(i, state)).join('')}</ul>` : `<p class="calm">Nothing waits on you.</p>`}
  </section>`
}

export function renderCards(snap, state) {
  const cards = snap.cards
  if (!cards.length) return `<section class="block" aria-labelledby="h-agents"><div class="block-head"><h2 id="h-agents">Agents</h2></div><p class="calm">No agents tracked right now.</p></section>`
  const body = cards
    .map((c) => {
      const open = state.openCards.has(c.id)
      const kids = c.children
        .map(
          (k) => `<li class="child state-${esc(k.state)}"><span class="cdot" aria-hidden="true"></span><span class="clabel" title="${esc(k.label)}">${esc(k.label)}</span><span class="crole">${esc(k.role)}</span><span class="mono cage">${ago(k.lastOutputS)}</span></li>`
        )
        .join('')
      const kidsCount = c.children.length + c.earlierChildren
      return `
      <article class="card card-${esc(c.card)}">
        <div class="card-top">
          <h3 title="${esc(c.title || c.project)}">${esc(c.title || c.project)}</h3>
          <span class="chip">${esc(c.role)}</span>
        </div>
        <div class="card-mid">
          <span class="state"><span class="sdot" aria-hidden="true"></span>${CARD_LABEL[c.card] ?? esc(c.card)}</span>
          <span class="mono age" title="Since its last output">${c.ageS === null ? '' : ago(c.ageS)}</span>
        </div>
        <p class="outcome" title="${esc(c.outcome)}">${esc(c.outcome)}</p>
        ${
          kidsCount
            ? `<button type="button" class="link small" data-action="toggle-card" data-id="${esc(c.id)}" data-key="card-${esc(c.id)}" aria-expanded="${open}">${c.children.length ? `${open ? 'Hide' : 'Show'} ${plural(c.children.length, 'child', 'children')}${c.earlierChildren ? ` · ${c.earlierChildren} earlier` : ''}` : `${plural(c.earlierChildren, 'earlier child', 'earlier children')}`}</button>
               ${open ? `<ul class="children">${kids || '<li class="muted">Only earlier ones, folded away</li>'}</ul>` : ''}`
            : ''
        }
      </article>`
    })
    .join('')
  return `<section class="block" aria-labelledby="h-agents"><div class="block-head"><h2 id="h-agents">Agents <span class="count">${countText(cards.length, snap.partial?.agents)}</span></h2></div><div class="cards">${body}</div></section>`
}

export function renderToday(snap) {
  const t = snap.today
  const tile = (n, label, hint, capped = false) =>
    `<div class="tile"${n === null ? ` title="${hint}"` : ''}><span class="num mono">${n === null ? '—' : esc(n) + (capped ? '+' : '')}</span><span class="tile-label">${label}</span>${n === null ? `<span class="fine">${hint}</span>` : ''}</div>`
  return `
  <section class="block" aria-labelledby="h-today">
    <div class="block-head"><h2 id="h-today">Today</h2></div>
    <div class="tiles">
      ${tile(t.merged, 'PRs merged', 'not available')}
      ${tile(t.open, 'Open PRs', 'not available')}
      ${tile(t.blocks, 'Guard blocks', 'not available', t.blocksCapped)}
    </div>
    <div class="afk-line"><span title="${esc(AFK_HELP)}">AFK mode</span>${afkSwitch(snap, 'today')}</div>
  </section>`
}

/** A button that copies a command for the person to run. The panel changes nothing itself. */
export function cmdButton(command, key, label = 'Copy command', extra = '') {
  return `<button type="button" class="btn small${extra}" data-action="copy" data-text="${esc(command)}" data-key="${esc(key)}" title="${esc(command)}">${esc(label)}</button>`
}

/** A setting's value, shown read-only. */
export function valueText(v) {
  return v === true ? 'on' : v === false ? 'off' : String(v ?? '—')
}

/** A setting, read-only: its value and the command that changes it (a boolean's flip, else the
 *  current value to edit). The person runs the command; the panel never writes a setting. */
export function renderSettingControl(s, keyPrefix) {
  const id = `${keyPrefix}-${s.key}`
  if (s.state === 'unavailable') return `<span class="muted small-text">not available</span>`
  const next = s.type === 'boolean' ? String(!s.value) : String(s.value)
  return `<span class="mono val">${esc(valueText(s.value))}</span>${cmdButton(`ah-engine settings set ${s.key} ${next}`, id, s.type === 'boolean' ? (s.value === true ? 'Copy: turn off' : 'Copy: turn on') : 'Copy command')}`
}

const AFK_HELP = "Agents work silently and log a digest while you're away."

/** AFK mode, read-only: its state and the command that flips it. */
export function afkSwitch(snap, keyPrefix) {
  const on = snap.afk?.on
  if (on === null || on === undefined) return `<span class="muted small-text">not available</span>`
  return `<span class="mono val">${on ? 'on' : 'off'}</span>${cmdButton(`ah-engine afk ${on ? 'off' : 'on'}`, `${keyPrefix}-afk`, on ? 'Copy: turn off' : 'Copy: turn on')}`
}

/** AFK mode's state alone, for the Simple view (which never shows a command to copy). */
export function afkState(snap) {
  const on = snap.afk?.on
  return on === null || on === undefined ? `<span class="muted small-text">not available</span>` : `<span class="mono val">${on ? 'on' : 'off'}</span>`
}

/** Auto update's value alone, for the Simple view. */
export function autoUpdateState(snap) {
  const v = autoUpdateValue(snap)
  return v === null ? `<span class="muted small-text">not available</span>` : `<span class="mono val">${esc(v)}</span>`
}

export function afkRow(snap) {
  return `<li class="setting-row"><span class="setting-name" title="${esc(AFK_HELP)}">AFK mode</span>${afkSwitch(snap, 'quick')}</li>`
}

/** engine.autoUpdate is off|stable|dev. */
export function autoUpdateValue(snap) {
  const v = snap.settings?.find((x) => x.key === 'engine.autoUpdate')?.value
  return v === 'off' || v === 'stable' || v === 'dev' ? v : null
}

/** Auto update, read-only: its value and the command that flips it (off <-> stable). */
export function autoUpdateSwitch(snap, keyPrefix) {
  const v = autoUpdateValue(snap)
  if (v === null) return `<span class="muted small-text">not available</span>`
  const on = v !== 'off'
  return `<span class="mono val">${esc(v)}</span>${cmdButton(`ah-engine settings set engine.autoUpdate ${on ? 'off' : 'stable'}`, `${keyPrefix}-autoupdate`, on ? 'Copy: turn off' : 'Copy: turn on')}`
}

export function autoUpdateRow(snap) {
  const v = autoUpdateValue(snap)
  return `<li class="setting-row"><span class="setting-name">Auto update${v === 'dev' ? ' <span class="chip">dev</span>' : ''}</span>${autoUpdateSwitch(snap, 'quick')}</li>`
}

export function renderQuickRows(snap) {
  const rows = snap.quick
    .map(
      (s) => `<li class="setting-row"><span class="setting-name">${esc(s.label)}${s.safety ? ' <span class="chip">safety</span>' : ''}</span>${renderSettingControl(s, 'quick')}</li>`
    )
    .join('')
  return `<ul class="settings">${afkRow(snap)}${autoUpdateRow(snap)}${rows}</ul>
  <button type="button" class="link small" data-action="goto-updates" data-key="goto-updates">Updates and versions in Advanced</button>`
}

// ---- advanced view -----------------------------------------------------------------------------

export function renderAdvanced(state) {
  const tab = state.tab
  const tabs = ADVANCED_TABS.map(
    (t) =>
      `<button type="button" role="tab" id="tab-${t.id}" aria-controls="panel-${t.id}" aria-selected="${t.id === tab}" tabindex="${t.id === tab ? 0 : -1}" data-action="tab" data-value="${t.id}" data-key="tab-${t.id}">${t.label}</button>`
  ).join('')
  const body = safe(ADVANCED_TABS.find((t) => t.id === tab)?.label ?? 'This view', () =>
    tab === 'overview'
      ? renderOverview(state)
      : tab === 'live'
      ? renderLive(state)
      : tab === 'updates'
      ? renderUpdates(state)
      : tab === 'defects'
      ? renderDefects(state)
      : tab === 'health'
        ? renderEngineHealth(state)
        : tab === 'mesh'
          ? renderMesh(state)
          : tab === 'tasks'
            ? renderTasks(state)
            : tab === 'settings'
              ? renderSettings(state)
              : renderGuards(state))
  return `
    ${renderHealth(state.snapshot)}
    <div class="tabs" role="tablist" aria-label="Advanced views">${tabs}</div>
    <section class="tabpanel" role="tabpanel" id="panel-${esc(tab)}" aria-labelledby="tab-${esc(tab)}">${body}</section>`
}

/** The updater commands the person runs. The panel runs only the release check. */
const UPDATE_COMMANDS = [
  { action: 'now', label: 'Update now', command: 'ah-engine update --channel stable' },
  { action: 'force', label: 'Force update', command: 'ah-engine update --channel stable --force --yes', warn: 'Force can DOWNGRADE the engine and overrides the dirty-tree and version-mismatch refusals.' },
  { action: 'rollback', label: 'Roll back', command: 'ah-engine update --rollback', warn: 'Restores the previous engine and hook binaries.' }
]

/** The Updates card: versions, the release check, and the commands to update. Read-only. */
export function renderUpdates(state) {
  const snap = state.snapshot
  const v = snap.versions ?? {}
  const u = snap.update ?? {}
  const c = snap.updateCheck
  const busy = state.updateBusy === 'check'
  const au = autoUpdateValue(snap)
  const check = `<button type="button" class="btn small" data-action="update-check" data-key="update-check" title="Asks the updater for the newest stable release. It changes nothing; the updater contacts GitHub, not this plugin."${busy ? ' disabled' : ''}>${busy ? 'Checking…' : 'Check for updates'}</button>`
  const commands = UPDATE_COMMANDS.map(
    (b) => `<li class="setting-row"><span class="setting-name">${esc(b.label)}${b.warn ? `<p class="fine">${esc(b.warn)}</p>` : ''}</span>${cmdButton(b.command, `update-${b.action}`, 'Copy command', b.warn ? ' danger' : '')}</li>`
  ).join('')
  const r = state.updateResult
  const result = r
    ? `<div class="update-result${r.ok ? '' : ' failed'}" role="status"><pre>${esc(r.message)}</pre>${!r.ok && r.copy ? cmdButton(r.copy, 'update-copy', 'Run in terminal') : ''}</div>`
    : ''
  const latest = c ? (c.error && !c.version ? `check failed: ${esc(c.error)}` : `${c.version ? esc(c.version) : 'none'} · ${agoMs(c.checkedAt, state.now)} ago`) : 'not checked'
  return `
    <div class="block-head"><h2>Updates</h2></div>
    <ul class="settings">
      <li class="setting-row"><span class="setting-name">Auto update${au === 'dev' ? ' <span class="chip">dev</span>' : ''}</span>${autoUpdateSwitch(snap, 'adv')}</li>
    </ul>
    <p class="fine">Auto update checks at most once a day. Channel: <span class="mono">${esc(au ?? '—')}</span>.</p>
    <h3 class="sub-head">Engine</h3>
    <ul class="kvs">
      <li class="kv"><span>Installed</span><span class="mono">${esc(v.engine ?? '—')}</span></li>
      <li class="kv"><span>Latest stable</span><span class="mono${u.engine ? ' update' : ''}">${latest}</span></li>
    </ul>
    ${u.engine ? `<p class="fine update">update ready → ${esc(u.engine)}</p>` : ''}
    <div class="row-actions wrap">${check}</div>
    ${result}
    <ul class="settings">${commands}</ul>
    <h3 class="sub-head">Client</h3>
    <ul class="kvs"><li class="kv"><span>anti-hall plugin</span><span class="mono">${esc(v.client ?? '—')}</span></li></ul>
    ${u.client ? `<p class="fine update">update ready → ${esc(u.client)}</p>` : ''}
    <ul class="settings"><li class="setting-row"><span class="setting-name">Update client</span>${cmdButton('ah-engine update', 'update-client')}</li></ul>
    <p class="fine">The panel is read-only: it runs only the release check. Copy a command and run it in a terminal; restart sessions to apply.</p>`
}

/** Everything the Simple view leaves out: the full inbox with every category, agent cards with
 *  their children, today's counts and AFK. */
export function renderOverview(state) {
  return `${renderInbox(state)}${renderCards(state.snapshot, state)}${renderToday(state.snapshot)}`
}

export function stripSvg(strip) {
  const max = Math.max(1, ...strip)
  const w = 6
  const gap = 2
  const h = 28
  const bars = strip
    .map((n, i) => {
      const bh = n === 0 ? 1.5 : Math.max(3, Math.round((n / max) * h))
      return `<rect x="${i * (w + gap)}" y="${h - bh}" width="${w}" height="${bh}" rx="1.5" class="${n === 0 ? 'bar zero' : 'bar'}"><title>${n} in hour ${i - strip.length + 1}</title></rect>`
    })
    .join('')
  return `<svg class="strip" viewBox="0 0 ${strip.length * (w + gap) - gap} ${h}" preserveAspectRatio="none" role="img" aria-label="Guard blocks per hour over the last 24 hours">${bars}</svg>`
}

export function guardFeed(blocks, since) {
  const counts = new Map()
  for (const b of blocks) if (b.ts >= since) counts.set(b.guard, (counts.get(b.guard) ?? 0) + 1)
  return [...counts.entries()].map(([guard, count]) => ({ guard, count })).sort((a, b) => b.count - a.count || a.guard.localeCompare(b.guard))
}

export function misfireCommand(block) {
  const title = `${block.guard} misfire: ${block.reason}`.slice(0, 160).replace(/'/g, '’')
  return `ah-engine defect report --class guard-false-positive --component ${block.guard} --title '${title}'`
}

export function renderGuards(state) {
  const snap = state.snapshot
  const g = snap.guards
  const windowMs = state.guardWindow === '1h' ? 3_600_000 : 86_400_000
  const since = state.now - windowMs
  const feed = guardFeed(g.blocks, since)
  const recent = g.blocks.filter((b) => b.ts >= since).slice(0, 40)
  const max = Math.max(1, ...feed.map((f) => f.count))
  const feedRows = feed
    .map((f) => `<li class="bar-row"><span class="bar-name" title="${esc(f.guard)}">${esc(f.guard)}</span><span class="bar-track"><span class="bar-fill" data-w="${Math.round((f.count / max) * 100)}"></span></span><span class="mono">${f.count}</span></li>`)
    .join('')
  const blockRows = recent
    .map(
      (b, i) => `<li class="log-row">
        <span class="mono t">${clock(b.ts)}</span>
        <div class="log-main"><p class="log-title"><strong>${esc(b.guard)}</strong>${b.tool ? ` <span class="muted">· ${esc(b.tool)}</span>` : ''}${b.repeat > 1 ? ` <span class="chip">×${b.repeat}</span>` : ''}</p>
        <p class="log-reason">${esc(b.reason)}</p></div>
        <button type="button" class="btn small ghost" data-action="copy" data-text="${esc(misfireCommand(b))}" data-key="misfire-${i}" title="Copies the defect report command to run in a terminal">Run in terminal</button>
      </li>`
    )
    .join('')
  const holds = g.holds
    .map((h) => `<li class="log-row"><span class="mono t">${clock(h.ts)}</span><div class="log-main"><p class="log-title"><strong>${esc(h.what)}</strong> <span class="muted">· ${esc(h.event)}</span></p></div></li>`)
    .join('')
  const f = snap.ownerForce
  const grants = f.grants
    .slice(0, 12)
    .map((x) => `<li class="log-row"><span class="mono t">${clock(x.ts)}</span><div class="log-main"><p class="log-title"><span class="chip">${esc(x.code)}</span> <code>${esc(x.call.join(' '))}</code></p><p class="log-reason muted">in ${esc(x.folder || '—')}</p></div></li>`)
    .join('')
  const refusals = f.refusals.map((r) => `<li class="kv"><span>${esc(r.reason.replace(/_/g, ' '))}</span><span class="mono">${compact(r.count)}</span></li>`).join('')
  return `
    <div class="block-head"><h2>Guard activity</h2>
      <div class="seg small" role="radiogroup" aria-label="Window">
        ${['1h', '1d'].map((w) => `<button type="button" role="radio" aria-checked="${state.guardWindow === w}" tabindex="${state.guardWindow === w ? 0 : -1}" data-action="guard-window" data-value="${w}" data-key="gw-${w}">${w === '1h' ? 'Hour' : 'Day'}</button>`).join('')}
      </div>
    </div>
    ${stripSvg(g.strip)}
    ${feed.length ? `<ul class="bars">${feedRows}</ul>` : `<p class="calm">No blocks in this window.</p>`}
    ${recent.length ? `<h3 class="sub-head">Latest blocks</h3><ul class="log">${blockRows}</ul>${moreNote(g.blocks.filter((b) => b.ts >= since).length, recent.length)}` : ''}
    <h3 class="sub-head">Capacity holds <span class="count">${g.holds.length}</span> <span class="muted small-text">last ${g.holdWindowMin} min</span></h3>
    ${holds ? `<ul class="log">${holds}</ul>` : `<p class="calm">No holds.</p>`}
    <h3 class="sub-head">Owner force</h3>
    ${grants ? `<ul class="log">${grants}</ul>${moreNote(f.grants.length, Math.min(12, f.grants.length), snap.partial?.grants)}` : `<p class="calm">No grants in the log tail.</p>`}
    <p class="fine">Refusals are counted by the engine, not logged one by one: ${compact(f.refusalsTotal)} since its counters began.</p>
    ${refusals ? `<ul class="kvs">${refusals}</ul>` : ''}`
}

export function filterDefects(defects, filters) {
  return defects.filter(
    (d) =>
      (!filters.status || d.status === filters.status) &&
      (!filters.project || d.project === filters.project) &&
      (!filters.cls || d.cls === filters.cls)
  )
}

function select(name, label, values, current) {
  const opts = ['', ...values].map((v) => `<option value="${esc(v)}"${v === current ? ' selected' : ''}>${v ? esc(v) : 'All'}</option>`).join('')
  return `<label class="field"><span>${label}</span><select data-action="filter" data-filter="${name}" data-key="filter-${name}">${opts}</select></label>`
}

export function renderDefects(state) {
  const snap = state.snapshot
  const uniq = (xs) => [...new Set(xs.filter(Boolean))].sort()
  const f = state.filters
  const shown = filterDefects(snap.defects, f)
  const rows = shown
    .slice(0, 80)
    .map(
      (d) => `<li class="log-row"><span class="sev sev-${esc(d.sev)}">${esc(d.sev.toUpperCase())}</span>
      <div class="log-main"><p class="log-title"><strong>${esc(d.cls)}</strong>${d.component ? ` <span class="muted">· ${esc(d.component)}</span>` : ''}</p>
      <p class="log-reason muted">${esc(d.project || '—')} · ${esc(d.status)}${d.awaitingRuling ? ' · awaits ruling' : ''} · ${agoMs(d.lastSeen, state.now)} ago</p></div></li>`
    )
    .join('')
  const dogAll = snap.dogfood.filter((r) => (!f.project || r.project === f.project) && (!f.check || r.check === f.check))
  const dog = dogAll
    .slice(0, 40)
    .map((r) => `<li class="log-row"><span class="mono t">${agoMs(r.ts, state.now)}</span><div class="log-main"><p class="log-title"><strong>${esc(r.check || 'report')}</strong> <span class="muted">· ${esc(r.project)}</span></p><p class="log-reason">${esc(r.text)}</p></div></li>`)
    .join('')
  return `
    <div class="block-head"><h2>Defects <span class="count">${countText(shown.length, snap.partial?.defects)}</span></h2></div>
    <div class="filters">
      ${select('status', 'Status', uniq(snap.defects.map((d) => d.status)), f.status)}
      ${select('project', 'Project', uniq([...snap.defects.map((d) => d.project), ...snap.dogfood.map((d) => d.project)]), f.project)}
      ${select('cls', 'Class', uniq(snap.defects.map((d) => d.cls)), f.cls)}
      ${select('check', 'Check', uniq(snap.dogfood.map((d) => d.check)), f.check)}
    </div>
    ${rows ? `<ul class="log">${rows}</ul>${moreNote(shown.length, Math.min(80, shown.length), snap.partial?.defects)}` : `<p class="calm">No defects match.</p>`}
    <h3 class="sub-head">Dogfood reports</h3>
    ${dog ? `<ul class="log">${dog}</ul>${moreNote(dogAll.length, Math.min(40, dogAll.length), snap.partial?.dogfood)}` : `<p class="calm">No reports match.</p>`}`
}

function meter(label, value, budget, unit) {
  const pct = value !== null && budget ? Math.min(100, Math.round((value / budget) * 100)) : 0
  const over = value !== null && budget !== null && value > budget
  return `<div class="meter${over ? ' over' : ''}"><div class="meter-head"><span>${label}</span><span class="mono">${value === null ? '—' : esc(value)}${unit}${budget ? ` <span class="muted">/ ${esc(budget)}${unit}</span>` : ''}</span></div>
    <span class="meter-track" role="meter" aria-label="${label}" aria-valuemin="0" aria-valuemax="${esc(budget ?? 0)}" aria-valuenow="${esc(value ?? 0)}"><span class="meter-fill" data-w="${pct}"></span></span></div>`
}

export function renderEngineHealth(state) {
  const t = state.snapshot.diagnostics
  const errs = t.errors
    .slice(0, 20)
    .map((e) => `<li class="log-row"><span class="mono t">${clock(e.ts)}</span><div class="log-main"><p class="log-title"><strong>${esc(e.kind)}</strong> <span class="muted">· ${esc(e.code)}</span></p><p class="log-reason mono">${esc(e.detail)}</p></div></li>`)
    .join('')
  return `
    <div class="block-head"><h2>Engine health</h2></div>
    ${meter('CPU', t.cpuPct, t.cpuBudgetPct, '%')}
    ${meter('Memory', t.memMb, t.memBudgetMb, ' MB')}
    <div class="tiles">
      <div class="tile"><span class="num mono">${t.hookP50Ms === null ? '—' : esc(t.hookP50Ms)}</span><span class="tile-label">hook p50 ms</span></div>
      <div class="tile"><span class="num mono">${t.hookP95Ms === null ? '—' : esc(t.hookP95Ms)}</span><span class="tile-label">hook p95 ms</span></div>
      <div class="tile"><span class="num mono">${compact(t.requests)}</span><span class="tile-label">requests</span></div>
    </div>
    <ul class="kvs">
      <li class="kv"><span>Blocks, lifetime</span><span class="mono">${compact(t.blocksTotal)}</span></li>
      <li class="kv"><span>Advisories, lifetime</span><span class="mono">${compact(t.advisoriesTotal)}</span></li>
    </ul>
    <h3 class="sub-head">Errors in the log tail <span class="count">${t.errors.length}</span></h3>
    ${errs ? `<ul class="log">${errs}</ul>${moreNote(t.errors.length, Math.min(20, t.errors.length))}` : `<p class="calm">No error lines.</p>`}
    <p class="fine">The engine's own local diagnostics, read from this computer. Nothing is sent anywhere.</p>`
}

const MESH_TITLE_MAX = 44

/** A mailbox row: the workspace title (cut short, whole on hover) or the short id when the roster
 *  does not know it. "Reply owed" shows only for a live agent. */
function meshBoxRow(b, now) {
  const cut = b.label.length > MESH_TITLE_MAX ? `${b.label.slice(0, MESH_TITLE_MAX - 1)}…` : b.label
  const tip = b.title ? `${b.title} (${b.id})` : b.id
  const chip = b.live && b.needsReply ? ' <span class="chip">reply owed</span>' : ''
  return `<li class="kv"><span title="${esc(tip)}">${esc(cut)}${chip}</span><span class="mono">${b.unread} unread · ${agoMs(b.lastTs, now)}</span></li>`
}

/** The owner's mailbox: what needs the person, apart from the engine's audit notes (info only). */
function meshOwnerRow(o) {
  if (!o) return ''
  const need = o.needsYou ? `<span class="chip">${o.needsYou} need${o.needsYou === 1 ? 's' : ''} you</span>` : '<span class="muted">nothing needs you</span>'
  const notes = o.notes ? ` <span class="muted small-text">${o.notes} audit note${o.notes === 1 ? '' : 's'} (info)</span>` : ''
  return `<ul class="kvs"><li class="kv"><span>Owner mailbox ${need}${notes}</span><span class="mono">${o.unread} unread</span></li></ul>`
}

export function renderMesh(state) {
  const m = state.snapshot.mesh
  const projects = m.projects
    .map((p, i) => {
      const shown = p.boxes.filter((b) => b.ended === null)
      const ended = p.boxes.filter((b) => b.ended !== null)
      const open = state.meshEnded?.[p.folder] === true
      const fold = ended.length
        ? `<button type="button" class="fold-head" data-action="toggle-mesh-ended" data-id="${esc(p.folder)}" data-key="mesh-ended-${i}" aria-expanded="${open}"><span>Ended or stale agents (${ended.length})</span><span class="chev" aria-hidden="true">${open ? '−' : '+'}</span></button>${open ? `<ul class="kvs">${ended.map((b) => meshBoxRow(b, state.now)).join('')}</ul>` : ''}`
        : ''
      const body = p.state !== 'ok' ? `<p class="calm">Not available: ${esc(p.message ?? p.state)}</p>` : `${meshOwnerRow(p.owner)}${shown.length ? `<ul class="kvs">${shown.map((b) => meshBoxRow(b, state.now)).join('')}</ul>` : ended.length || p.owner ? '' : `<p class="calm">Every mailbox read.</p>`}${fold}`
      return `<div class="mesh-project"><h3 class="sub-head">${esc(p.name)}${p.broadcastUnread ? ` <span class="muted small-text">${compact(p.broadcastUnread)} broadcast</span>` : ''}</h3>
        ${body}</div>`
    })
    .join('')
  const beats = m.heartbeats
    .map((b) => `<li class="child state-${esc(b.state)}"><span class="cdot" aria-hidden="true"></span><span class="clabel">${esc(b.project || b.id)}</span><span class="crole">${esc(b.hostState || b.state)}</span><span class="mono cage">${ago(b.lastOutputS)}</span></li>`)
    .join('')
  return `
    <div class="block-head"><h2>Mesh queue</h2></div>
    ${projects || `<p class="calm">No project mailbox read. Set a project folder in the plugin settings.</p>`}
    <h3 class="sub-head">Heartbeats</h3>
    ${beats ? `<ul class="children">${beats}</ul>` : `<p class="calm">No harness workspaces.</p>`}`
}

export function renderTasks(state) {
  const t = state.snapshot.tasks
  if (!t.windows.length) return `<div class="block-head"><h2>Task windows</h2></div><p class="calm">${esc(t.note ?? 'Not available')}</p>`
  const wins = t.windows
    .map((w) => {
      const rows = w.active
        .map((x) => `<li class="task status-${esc(x.status)}"><span class="tick" aria-hidden="true"></span><span class="task-text" title="${esc(x.content)}">${esc(x.content)}</span>${x.owner ? `<span class="chip">${esc(x.owner)}</span>` : ''}${x.blockedOn ? `<span class="fine block-on">${esc(x.blockedOn)}</span>` : ''}</li>`)
        .join('')
      return `<div class="window"><h3 class="sub-head">${esc(w.project || w.session.slice(0, 8))} <span class="muted small-text">${agoMs(w.updatedAt, state.now)} ago</span></h3>
        <ul class="tasks">${rows || '<li class="muted">No open tasks</li>'}</ul>
        <p class="fine">${w.backlog ? `${w.backlog} more in the backlog · ` : ''}${w.completed} completed</p></div>`
    })
    .join('')
  return `<div class="block-head"><h2>Task windows <span class="count">${t.windows.length}</span></h2></div>${wins}`
}

export function filterSettings(settings, query, changedOnly) {
  const q = query.trim().toLowerCase()
  return settings.filter((s) => (!q || s.key.toLowerCase().includes(q)) && (!changedOnly || (s.defaultValue !== null && String(s.value) !== String(s.defaultValue))))
}

export function renderSettings(state) {
  const all = state.snapshot.settings
  const shown = filterSettings(all, state.settingsQuery, state.changedOnly).slice(0, 120)
  const rows = shown
    .map((s) => {
      const changed = s.defaultValue !== null && String(s.value) !== String(s.defaultValue)
      const reset = changed ? cmdButton(`ah-engine settings reset ${s.key}`, `reset-${s.key}`, 'Copy reset', ' ghost') : ''
      return `<li class="setting-row wide${changed ? ' changed' : ''}">
        <div class="setting-name"><code>${esc(s.key)}</code>${s.safety ? ' <span class="chip">safety</span>' : ''}
          ${changed ? `<p class="fine">default <span class="mono">${esc(s.defaultValue)}</span> · now <span class="mono">${esc(s.value)}</span></p>` : ''}</div>
        <div class="setting-ctl">${renderSettingControl({ ...s, label: s.key }, 'adv')}${reset}</div>
      </li>`
    })
    .join('')
  return `
    <div class="block-head"><h2>Settings <span class="count">${filterSettings(all, state.settingsQuery, state.changedOnly).length}</span></h2></div>
    <div class="filters">
      <label class="field grow"><span>Search</span><input type="search" value="${esc(state.settingsQuery)}" placeholder="section.key" data-action="settings-search" data-key="settings-search" /></label>
      <label class="check"><input type="checkbox" ${state.changedOnly ? 'checked' : ''} data-action="changed-only" data-key="changed-only" /> Changed only</label>
    </div>
    ${rows ? `<ul class="settings">${rows}</ul>${moreNote(filterSettings(all, state.settingsQuery, state.changedOnly).length, shown.length)}` : `<p class="calm">No setting matches.</p>`}
    <p class="fine">Read-only: copy a command and run it in a terminal to change a setting.</p>`
}
