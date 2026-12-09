// The Simple view: what the owner tracks at a glance, in order. Needs you, Agents, Work progress,
// Anti-hallucination today, Health (problems only) and the two toggles. Every widget is a card
// that hides itself when it has nothing to say, and each one draws on its own: a widget that
// throws becomes one quiet line, never a blank panel. Pure functions, no DOM, no Orca.
import { ago, agoMs, compact, duration, esc, plain, plural } from './format.js'

const NEEDS_LIMIT = 4
const MESSAGES_SHOWN = 3
const MESSAGE_WINDOW_MS = 24 * 3_600_000
const TASKS_SHOWN = 5
const TOP_RULES = 3
/** Error lines in the log tail from this far back count in the health line. */
const ERROR_WINDOW_MS = 60 * 60_000

/** Draws one widget; a throw (an out-of-step snapshot after a reload) leaves a one-line note. */
export function safe(name, fn) {
  try {
    return fn()
  } catch (error) {
    return `<p class="fine widget-error">${esc(name)} could not be drawn: ${esc(error?.message ?? error)}</p>`
  }
}

const cardName = (c) => c.title || c.project
/** A name that says which project too: "harbor · main" when Orca's title is only a branch-like word. */
const fullName = (c) => {
  const base = String(c.projectPath ?? '').split('/').filter(Boolean).pop() ?? ''
  const name = cardName(c)
  return base && name && name !== base && !name.includes(base) && name.length <= 24 && !c.projectPath.includes(`/${name}`) ? `${base} · ${name}` : name
}

/** The Orca workspace an agent card runs in, matched by the title Orca shows for it. */
export function workspaceFor(card, snap) {
  const name = cardName(card)
  return (snap.workspaces ?? []).find((w) => w.name === name || w.name === card.project) ?? null
}

// ---- needs you ---------------------------------------------------------------------------------

/** What waits on the owner: owner-mailbox messages that ask something, then agents that went
 *  quiet with open work. Each row says in plain words what is needed. */
export function needsItems(state) {
  const snap = state.snapshot
  const asks = (snap.inbox ?? []).filter((i) => i.ownerAction && !state.readIds.has(i.id))
  // an agent leaves this list on its own once it writes output again
  const stuck = (snap.cards ?? []).filter((c) => c.card === 'stuck')
  // unread messages to the owner that ask nothing: listed here too, but not counted as needing you
  // only the last day's: older unread mail is in Advanced
  const since = (state.now ?? Date.now()) - MESSAGE_WINDOW_MS
  const messages = (snap.inbox ?? []).filter((i) => i.kind === 'message' && !i.ownerAction && !state.readIds.has(i.id) && (i.ts ?? 0) >= since)
  return { asks, stuck, messages, total: asks.length + stuck.length }
}

function askRow(item, state) {
  const open = state.openMsgs?.has(item.id) === true
  const what = item.kind === 'consent' ? 'Asks you' : 'Message'
  const ask = item.kind === 'consent' ? '<p class="inbox-ask">Answer it in your chat with that agent.</p>' : ''
  return `<li class="need kind-${esc(item.kind)}${open ? ' is-open' : ''}">
    <button type="button" class="need-toggle" data-action="toggle-msg" data-id="${esc(item.id)}" data-key="msg-${esc(item.id)}" aria-expanded="${open}">
      <span class="need-kind">${what}</span>
      <span class="need-title" title="${esc(plain(item.title))}">${esc(plain(item.title))}</span>
      <span class="need-meta">${esc(item.detail)}${item.ts ? ` · ${agoMs(item.ts, state.now)} ago` : ''}</span>
    </button>
    ${
      open
        ? `<div class="need-body"><pre class="inbox-full">${esc(item.body)}</pre>${ask}
           <div class="inbox-actions"><button type="button" class="btn small" data-action="mail-ack" data-id="${esc(item.id)}" data-project="${esc(item.projectPath ?? '')}" data-seq="${esc(item.seq ?? '')}" data-key="ack-${esc(item.id)}">Mark read</button></div></div>`
        : ''
    }
  </li>`
}

function stuckRow(card, state) {
  const ws = workspaceFor(card, state.snapshot)
  const quiet = card.ageS === null ? 'a while' : ago(card.ageS)
  const open = ws ? `<button type="button" class="btn small" data-action="open-worktree" data-id="${esc(ws.id)}" data-key="open-${esc(card.id)}">Open</button>` : ''
  return `<li class="need need-agent">
    <div class="need-line">
      <span class="need-kind look">Needs a look</span>
      <span class="need-title" title="${esc(cardName(card))}">${esc(cardName(card))}</span>
      <span class="need-meta">Silent ${esc(quiet)} with open work${card.outcome && card.outcome !== '—' ? ` · ${esc(card.outcome)}` : ''}</span>
    </div>
    ${open ? `<div class="need-acts">${open}</div>` : ''}
  </li>`
}

/** "Mark all read": per project checkout, the newest message's seq (the engine's cursor moves
 *  through it) and the ids to hide here. */
export function ackPlan(messages) {
  const by = new Map()
  for (const m of messages) {
    if (!m.projectPath || !Number.isSafeInteger(m.seq)) continue
    const p = by.get(m.projectPath) ?? { projectPath: m.projectPath, through: 0, ids: [] }
    p.through = Math.max(p.through, m.seq)
    p.ids.push(m.id)
    by.set(m.projectPath, p)
  }
  return [...by.values()]
}

export function renderNeedsYou(state) {
  const { asks, stuck, messages, total } = needsItems(state)
  if (!total && !messages.length) return ''
  const rows = [...asks.map((i) => askRow(i, state)), ...stuck.map((c) => stuckRow(c, state))]
  const shown = rows.slice(0, NEEDS_LIMIT)
  const more = rows.length - shown.length
  const msgShown = messages.slice(0, MESSAGES_SHOWN)
  const msgMore = messages.length - msgShown.length
  return `<section class="widget widget-needs" aria-labelledby="h-needs" id="inbox">
    <div class="widget-head"><h2 id="h-needs">${total ? 'Needs you' : 'Messages to you'}</h2>${total ? `<span class="count count-warn">${total}</span>` : `<span class="count">${messages.length}</span>`}</div>
    ${shown.length ? `<ul class="needs">${shown.join('')}</ul>` : ''}
    ${more > 0 ? `<button type="button" class="link small" data-action="goto-advanced" data-key="needs-more">${more} more in Advanced</button>` : ''}
    ${total && messages.length ? `<p class="fine sub">Messages to you <span class="count">${messages.length}</span></p>` : ''}
    ${msgShown.length ? `<ul class="needs">${msgShown.map((i) => askRow(i, state)).join('')}</ul>` : ''}
    ${messages.length ? `<div class="need-foot">${msgMore > 0 ? `<button type="button" class="link small" data-action="goto-advanced" data-key="msgs-more">${msgMore} more in Advanced</button>` : '<span></span>'}<button type="button" class="btn small ghost" data-action="mail-ack-all" data-acks="${esc(JSON.stringify(ackPlan(messages)))}" data-key="msgs-ack-all">Mark all read</button></div>` : ''}
  </section>`
}

// ---- agents ------------------------------------------------------------------------------------

const ORDER = { stuck: 0, working: 1, idle: 2, 'done-unarchived': 3 }
const STATE_WORD = { stuck: 'Needs a look', working: 'Working', idle: 'Idle' }

/** Spend against the engine's per-agent runtime budget: a 0-100 fill and a tone (advise at 100%,
 *  order at 250%, as the engine's runtime steps do by default). */
export function budgetOf(tokens, budget) {
  if (typeof tokens !== 'number' || !budget) return null
  const pct = Math.round((tokens / budget) * 100)
  return { pct, fill: Math.min(100, pct), tone: pct >= 250 ? 'bad' : pct >= 100 ? 'warn' : 'ok' }
}

function agentRow(card, state) {
  const snap = state.snapshot
  const budget = budgetOf(card.tokens, snap.agentBudget?.tokens)
  const run = card.startedAt ? duration((state.now - card.startedAt) / 1000) : null
  const facts = [run ? `<span title="Running since its session started">${esc(run)}</span>` : '', typeof card.tokens === 'number' ? `<span title="Tokens spent, cache reads weighted as the engine counts them">${compact(card.tokens)} tok</span>` : '']
    .filter(Boolean)
    .join('<span class="sep" aria-hidden="true">·</span>')
  const bar = budget
    ? `<span class="budget tone-${budget.tone}" title="${budget.pct}% of the ${esc(compact(snap.agentBudget.tokens))}-token runtime budget (lifetime spend; the engine's nudges count from the last outcome)"><span class="meter-track"><span class="meter-fill" data-w="${budget.fill}"></span></span></span>`
    : ''
  const kids = (card.children ?? []).filter((k) => k.state !== 'done').length
  return `<li class="agent agent-${esc(card.card)}">
    <div class="agent-top">
      <span class="sdot" aria-hidden="true"></span>
      <span class="agent-name" title="${esc(fullName(card))}">${esc(fullName(card))}</span>
      <span class="agent-state">${STATE_WORD[card.card] ?? esc(card.card)}${kids ? ` · ${plural(kids, 'helper')}` : ''}</span>
    </div>
    ${facts || bar ? `<div class="agent-facts mono">${facts}${bar}</div>` : ''}
    ${card.outcome && card.outcome !== '—' ? `<p class="agent-outcome" title="${esc(card.outcome)}">${esc(card.outcome)}</p>` : ''}
  </li>`
}

export function renderAgents(state) {
  const cards = (state.snapshot.cards ?? []).filter((c) => c.card !== 'done-unarchived').sort((a, b) => (ORDER[a.card] ?? 9) - (ORDER[b.card] ?? 9) || (a.ageS ?? 1e12) - (b.ageS ?? 1e12))
  if (!cards.length) return ''
  const live = cards.filter((c) => c.card !== 'idle')
  const idle = cards.filter((c) => c.card === 'idle')
  const open = state.showIdle === true
  const rows = [...live, ...(open ? idle : [])].map((c) => agentRow(c, state)).join('')
  const fold = idle.length ? `<button type="button" class="link small" data-action="toggle-idle" data-key="toggle-idle" aria-expanded="${open}">${open ? 'Hide idle' : `${idle.length} idle`}</button>` : ''
  return `<section class="widget" aria-labelledby="h-agents">
    <div class="widget-head"><h2 id="h-agents">Agents</h2><span class="count">${live.length} live</span></div>
    ${rows ? `<ul class="agents">${rows}</ul>` : `<p class="calm">No agent is working right now.</p>`}
    ${fold}
  </section>`
}

// ---- work progress -----------------------------------------------------------------------------

/** A task window without a store: open work only. Its snapshot drops finished tasks, so a done
 *  count from it would be a false 0%. */
export function openOf(w) {
  const active = w.active ?? []
  const next = active.find((t) => t.status === 'in_progress') ?? active[0] ?? null
  return { open: active.length + (w.backlog ?? 0), next }
}

const PLAN_HOW = 'done ÷ (done + window + blocked + backlog), from the project task store; dropped tasks do not count'

function planTitle(p, snap) {
  const card = (snap.cards ?? []).find((c) => c.id.toLowerCase() === String(p.session).toLowerCase())
  const base = String(p.projectPath ?? '').split('/').filter(Boolean).pop() ?? ''
  return card ? fullName(card) : base || `session ${String(p.session).slice(0, 8)}`
}

export function renderProgress(state) {
  const snap = state.snapshot
  const plans = (snap.plans ?? []).filter((p) => p.total > 0)
  const covered = new Set(plans.map((p) => String(p.session).toLowerCase()))
  const windows = (snap.tasks?.windows ?? []).filter((w) => !covered.has(String(w.session).toLowerCase()) && openOf(w).open > 0)
  if (!plans.length && !windows.length) return ''
  const planRows = plans.map((p) => {
    const pct = Math.round((p.done / p.total) * 100)
    const parts = [p.window ? `${p.window} in progress` : '', p.blocked ? `${p.blocked} blocked` : '', p.backlog ? `${p.backlog} in backlog` : ''].filter(Boolean)
    return `<li class="plan">
        <div class="plan-top"><span class="plan-name" title="${esc(planTitle(p, snap))}">${esc(planTitle(p, snap))}</span><span class="mono plan-pct" title="${esc(PLAN_HOW)}">${p.done} of ${p.total} done · ${pct}%</span></div>
        <span class="meter-track" title="${esc(PLAN_HOW)}"><span class="meter-fill" data-w="${pct}"></span></span>
        ${p.next ? `<p class="plan-next" title="${esc(p.next)}"><span class="muted">Next:</span> ${esc(p.next)}</p>` : ''}
        ${parts.length ? `<p class="fine">${parts.join(' · ')}</p>` : ''}
      </li>`
  })
  const windowRows = windows.map((w) => {
    const o = openOf(w)
    return `<li class="plan">
        <div class="plan-top"><span class="plan-name" title="${esc(w.project)}">${esc(w.project || 'session ' + String(w.session).slice(0, 8))}</span><span class="mono plan-pct" title="No task store for this session: open tasks only">${plural(o.open, 'open task')}</span></div>
        ${o.next ? `<p class="plan-next" title="${esc(o.next.content)}"><span class="muted">Next:</span> ${esc(o.next.content)}</p>` : ''}
      </li>`
  })
  const rows = [...planRows, ...windowRows]
  const shown = rows.slice(0, TASKS_SHOWN)
  const more = rows.length - shown.length
  return `<section class="widget" aria-labelledby="h-progress">
    <div class="widget-head"><h2 id="h-progress">Work progress</h2></div>
    <ul class="plans">${shown.join('')}</ul>
    ${more > 0 ? `<button type="button" class="link small" data-action="goto-tab" data-value="tasks" data-key="progress-more">${more} more in Advanced</button>` : ''}
  </section>`
}

// ---- anti-hallucination today ------------------------------------------------------------------

/** Today's guard picture: totals from the engine's telemetry day (all projects), and from the
 *  (scoped) guard blocks of the same day the rules that fired most. Misfires are defect reports
 *  filed since the same start. */
export function ahToday(snap, project) {
  const ah = snap.ah ?? {}
  const since = ah.since ?? startOfDay(snap.takenAt)
  const blocks = (snap.guards?.blocks ?? []).filter((b) => b.ts >= since)
  const counts = new Map()
  for (const b of blocks) {
    const rule = b.rule || b.guard || 'guard'
    counts.set(rule, (counts.get(rule) ?? 0) + 1)
  }
  const top = [...counts.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])).slice(0, TOP_RULES)
  const misfires = (snap.defects ?? []).filter((d) => (d.reportedAt ?? 0) >= since).length
  return { ...ah, since, top, blocksToday: blocks.length, misfires, scoped: !!project }
}

function stat(n, label, hint, tone = '') {
  return `<div class="stat${tone ? ` tone-${tone}` : ''}" title="${esc(hint)}"><span class="num mono">${compact(n ?? null)}</span><span class="stat-label">${label}</span></div>`
}

export function renderAh(state) {
  const a = ahToday(state.snapshot, state.project)
  if (a.checks === null && a.top.length === 0 && !a.misfires) return ''
  const rest = (a.skipped ?? 0) + (a.failed ?? 0)
  const totals =
    a.checks === null
      ? ''
      : `<p class="ah-total"><span class="mono">${compact(a.checks)}</span> hook checks today<span class="muted">${a.scoped ? ', all projects' : ''}</span></p>
    <div class="stats">
      ${stat(a.passed, 'Passed', 'Hook checks that let the call through')}
      ${stat(a.warned, 'Warned', 'Hook checks that let it through with a warning')}
      ${stat(a.blocked, 'Blocked', 'Calls and replies a guard stopped', a.blocked ? 'warn' : '')}
    </div>
    ${rest ? `<p class="fine">Plus ${compact(a.skipped ?? 0)} skipped${a.failed ? ` and ${compact(a.failed)} timed out or failed` : ''}: together they make the total.</p>` : ''}`
  const max = a.top[0]?.[1] ?? 1
  const rules = a.top.length
    ? `<ul class="rules">${a.top
        .map(([rule, n]) => `<li class="rule"><span class="rule-name" title="${esc(rule)}">${esc(rule)}</span><span class="rule-bar"><span class="meter-track"><span class="meter-fill" data-w="${Math.round((n / max) * 100)}"></span></span></span><span class="mono rule-n">${n}</span></li>`)
        .join('')}</ul>`
    : ''
  const line = [
    a.claimsFlagged ? `${compact(a.claimsFlagged)} claims flagged` : '',
    `<span${a.misfires ? ' class="look"' : ''}>${plural(a.misfires, 'misfire')} reported</span>`
  ].filter(Boolean)
  return `<section class="widget" aria-labelledby="h-ah">
    <div class="widget-head"><h2 id="h-ah">Anti-hallucination today</h2></div>
    ${totals}
    ${rules ? `<p class="fine sub">Rules that fired most${a.scoped ? ' here' : ''}</p>${rules}` : ''}
    <p class="fine">${line.join(' · ')}</p>
  </section>`
}

function startOfDay(ts) {
  const d = new Date(ts || Date.now())
  d.setHours(0, 0, 0, 0)
  return d.getTime()
}

// ---- health (problems only) --------------------------------------------------------------------

const BUDGET_WORD = { mem: 'memory', cpu: 'CPU' }

/** The engine's problems, one short line each with its cause. Empty when it is healthy. */
export function healthProblems(snap) {
  const e = snap.engine ?? {}
  const d = snap.diagnostics ?? {}
  const out = []
  if (e.health === 'down') out.push({ tone: 'bad', text: e.headline || 'Engine not running' })
  if (e.inStep === false) out.push({ tone: 'warn', text: 'Engine and plugin versions differ' })
  for (const b of e.breached ?? []) {
    if (b === 'mem') out.push({ tone: 'warn', text: d.memMb !== null && d.memBudgetMb ? `Memory ${d.memMb}/${d.memBudgetMb} MB` : 'Memory over budget' })
    else if (b === 'cpu') out.push({ tone: 'warn', text: d.cpuPct !== null && d.cpuBudgetPct ? `CPU ${Math.round(d.cpuPct * 10) / 10}/${d.cpuBudgetPct}%` : 'CPU over budget' })
    else out.push({ tone: 'warn', text: `${BUDGET_WORD[b] ?? b} over budget` })
  }
  if (e.degraded && !out.length) out.push({ tone: 'warn', text: 'Running degraded' })
  const errors = recentErrorLines(snap)
  if (errors.length >= 5) {
    const top = errorGroups(errors)[0]
    out.push({ tone: 'warn', text: `${errors.length} log errors in 1 h${top ? ` · mostly ${top.label}` : ''}` })
  }
  return out
}

export function recentErrorLines(snap) {
  const since = (snap.takenAt ?? Date.now()) - ERROR_WINDOW_MS
  return (snap.diagnostics?.errors ?? []).filter((x) => x.ts >= since)
}

export function recentErrors(snap) {
  return recentErrorLines(snap).length
}

/** Error lines grouped by kind and their message without numbers, most frequent first. */
export function errorGroups(lines) {
  const by = new Map()
  for (const l of lines) {
    const msg = String(l.detail ?? '').replace(/\(os error \d+\)|\d+/g, '').replace(/\s+/g, ' ').trim()
    const key = `${l.kind}|${msg}`
    const g = by.get(key) ?? { label: `${l.kind}${msg ? `: ${msg}` : ''}`.slice(0, 80), count: 0, last: 0 }
    g.count += 1
    g.last = Math.max(g.last, l.ts)
    by.set(key, g)
  }
  return [...by.values()].sort((a, b) => b.count - a.count || b.last - a.last)
}

function meter(label, value, budget, unit) {
  const pct = value !== null && budget ? Math.min(100, Math.round((value / budget) * 100)) : 0
  const over = value !== null && budget && value > budget
  return `<div class="meter${over ? ' over' : ''}"><div class="meter-head"><span>${label}</span><span class="mono">${value === null || value === undefined ? '—' : esc(Math.round(value * 10) / 10)}${unit}${budget ? ` <span class="muted">of ${esc(budget)}${unit}</span>` : ''}</span></div>
    <span class="meter-track"><span class="meter-fill" data-w="${pct}"></span></span></div>`
}

export function renderHealthProblems(state) {
  const snap = state.snapshot
  const problems = healthProblems(snap)
  if (!problems.length) return ''
  const open = state.healthOpen === true
  const d = snap.diagnostics ?? {}
  const tone = problems.some((p) => p.tone === 'bad') ? 'bad' : 'warn'
  const groups = errorGroups(recentErrorLines(snap))
  const errs = groups.length
    ? `<p class="fine sub">Log errors in the last hour</p><ul class="errs">${groups
        .slice(0, 6)
        .map((g) => `<li class="err"><span class="err-text mono" title="${esc(g.label)}">${esc(g.label)}</span><span class="mono err-n">${g.count}×</span></li>`)
        .join('')}</ul>`
    : '<p class="fine">No log errors in the last hour.</p>'
  return `<section class="widget widget-health tone-${tone}" aria-labelledby="h-health">
    <button type="button" class="health-toggle" data-action="toggle-health" data-key="toggle-health" aria-expanded="${open}">
      <span class="health-head"><span class="dot" aria-hidden="true"></span><h2 id="h-health">Health</h2><span class="chev" aria-hidden="true"></span></span>
      <span class="health-text">${problems.map((p) => `<span class="problem">${esc(p.text)}</span>`).join('')}</span>
    </button>
    ${
      open
        ? `<div class="health-body">${meter('Memory', d.memMb ?? null, d.memBudgetMb ?? null, ' MB')}${meter('CPU', d.cpuPct ?? null, d.cpuBudgetPct ?? null, '%')}
           ${errs}
           <button type="button" class="link small" data-action="goto-tab" data-value="health" data-key="health-more">Engine health in Advanced</button></div>`
        : ''
    }
  </section>`
}

// ---- toggles -----------------------------------------------------------------------------------

/** AFK and auto update, read-only: their state, and where to find the command that changes them. */
export function renderToggles(snap, afkState, autoUpdateState, autoUpdateValue) {
  const dev = autoUpdateValue(snap) === 'dev' ? ' <span class="chip">dev</span>' : ''
  return `<section class="widget" aria-labelledby="h-toggles">
    <div class="widget-head"><h2 id="h-toggles">Switches</h2></div>
    <ul class="settings">
      <li class="setting-row"><span class="setting-name" title="Agents work silently and log a digest while you're away.">AFK mode</span>${afkState(snap)}</li>
      <li class="setting-row"><span class="setting-name">Auto update${dev}</span>${autoUpdateState(snap)}</li>
    </ul>
    <button type="button" class="link small" data-action="goto-tab" data-value="settings" data-key="goto-settings">Change in Advanced → Settings</button>
  </section>`
}
