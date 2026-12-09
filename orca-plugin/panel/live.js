// The Advanced "Live" tab: Sessions, Defects, PRs and CI, Machine, Rules. Each section is a card
// that draws on its own (a throw or a missing source becomes one quiet line, never a blank tab).
// Pure functions, no DOM, no Orca.
import { agoMs, compact, esc, plain, plural } from './format.js'
import { safe } from './simple.js'

const SESSIONS_SHOWN = 6
const DEFECTS_SHOWN = 5
const PRS_SHOWN = 6
const RULES_SHOWN = 8
const BREACHES_SHOWN = 3
/** A context reading older than this is shown as "as of" (the statusline writes it while the session runs). */
const CONTEXT_STALE_MS = 30 * 60_000
/** A process-watch report older than this is called out. */
const REPORT_STALE_MS = 10 * 60_000
const CONTEXT_WARN_PCT = 80

function section(id, title, count, body) {
  return `<section class="widget" aria-labelledby="h-${id}">
    <div class="widget-head"><h2 id="h-${id}">${esc(title)}</h2>${count ? `<span class="count">${esc(count)}</span>` : ''}</div>
    ${body}
  </section>`
}

const unavailable = (why) => `<p class="calm">Not available: ${esc(why)}</p>`

// ---- sessions ------------------------------------------------------------------------------------

/** "harbor · main" when Orca's title is only a branch-like word, else the title. */
function sessionName(s) {
  const base = String(s.projectPath ?? '').split('/').filter(Boolean).pop() ?? ''
  const name = s.project || s.session.slice(0, 8)
  return base && name !== base && !name.includes(base) && name.length <= 24 ? `${base} · ${name}` : name
}

export function sessionRow(s, now) {
  const stale = s.contextAt !== null && now - s.contextAt > CONTEXT_STALE_MS
  const pct = s.contextPct
  const est = s.contextSource === 'transcript'
  const how = est ? 'Estimated from the last reply\'s token use over the session\'s window' : 'As the statusline wrote it'
  const ctx =
    pct === null
      ? `<span class="mono plan-pct" title="No context reading: the statusline has not written one and the transcript has no reply yet">context unknown</span>`
      : `<span class="mono plan-pct" title="${how}; read ${agoMs(s.contextAt, now)} ago">context ${est ? '~' : ''}${pct}%${stale ? ` · ${agoMs(s.contextAt, now)} ago` : ''}</span>`
  const meter = pct === null ? '' : `<span class="meter${pct >= CONTEXT_WARN_PCT ? ' over' : ''}${stale ? ' stale' : ''}"><span class="meter-track"><span class="meter-fill" data-w="${Math.min(100, pct)}"></span></span></span>`
  const h = s.handover
  const handover = h
    ? `<p class="clamp" title="${esc(plain(h.summary))}"><span class="muted">Handover${h.seq ? ` ${h.seq}` : ''} · ${esc(h.date)}:</span> ${esc(plain(h.summary))}</p>`
    : `<p class="fine">No handover written yet.</p>`
  return `<li class="plan"><div class="plan-top"><span class="plan-name" title="${esc(s.projectPath)}">${esc(sessionName(s))}</span>${ctx}</div>${meter}${handover}</li>`
}

export function renderSessions(snap, now) {
  const rows = snap.insight?.sessions
  if (rows === null || rows === undefined) return section('sessions', 'Sessions', '', unavailable('the engine listed no live sessions'))
  if (!rows.length) return section('sessions', 'Sessions', '', `<p class="calm">No live session.</p>`)
  const sorted = [...rows].sort((a, b) => (b.contextPct ?? -1) - (a.contextPct ?? -1))
  const shown = sorted.slice(0, SESSIONS_SHOWN)
  const more = sorted.length - shown.length
  return section('sessions', 'Sessions', String(rows.length), `<ul class="plans">${shown.map((s) => safe('A session', () => sessionRow(s, now))).join('')}</ul>${more > 0 ? `<p class="fine">${plural(more, 'more session')} not shown.</p>` : ''}`)
}

// ---- defects -------------------------------------------------------------------------------------

/** Open and in-flight reports by the status the maintainers gave them. */
export function defectStatusCounts(defects) {
  const by = new Map()
  for (const d of defects) by.set(d.status || 'open', (by.get(d.status || 'open') ?? 0) + 1)
  return by
}

export function renderDefectsCard(snap, now) {
  const all = snap.defects ?? []
  const open = all.filter((d) => d.status === 'open')
  const by = defectStatusCounts(all)
  const order = ['open', 'ack', 'partial', 'fixed', 'notabug', 'dup', 'wontfix']
    const label = { ack: 'acknowledged', partial: 'partly fixed', fixed: 'fixed', notabug: 'not a bug', dup: 'duplicate', wontfix: "won't fix" }
  const resolved = order
    .filter((k) => k !== 'open' && by.has(k))
    .map((k) => `${compact(by.get(k))} ${label[k] ?? k}`)
    .join(' · ')
  const rows = open
    .slice(0, DEFECTS_SHOWN)
    .map(
      (d) => `<li class="log-row"><span class="sev sev-${esc(d.sev)}">${esc(String(d.sev).toUpperCase())}</span>
      <div class="log-main"><p class="log-title"><strong>${esc(d.cls)}</strong>${d.component ? ` <span class="muted">· ${esc(d.component)}</span>` : ''}</p>
      <p class="log-reason muted">${esc(d.project || '—')}${d.awaitingRuling ? ' · awaits ruling' : ''} · ${agoMs(d.lastSeen, now)} ago</p></div></li>`
    )
    .join('')
  if (!all.length) return section('livedefects', 'Defects', '', `<p class="calm">No misfire reports on file.</p>`)
  const awaiting = open.filter((d) => d.awaitingRuling).length
  return section(
    'livedefects',
    'Defects',
    `${open.length} open`,
    `${resolved ? `<p class="fine">Closed out: ${resolved}.</p>` : ''}
    ${awaiting ? `<p class="fine">${awaiting === open.length ? 'None of the open reports has a ruling yet' : `${awaiting} of ${open.length} open reports wait for a ruling`}.</p>` : ''}
    ${rows ? `<h3 class="sub-head">Newest open</h3><ul class="log">${rows}</ul>` : `<p class="calm">Nothing open.</p>`}
    ${open.length > DEFECTS_SHOWN ? `<button type="button" class="link small" data-action="tab" data-value="defects" data-key="live-defects-all">All ${open.length} open reports</button>` : ''}`
  )
}

// ---- PRs and CI ----------------------------------------------------------------------------------

/** Rows worth a line: an open PR, failing CI, CI still running. Merged and idle branches are only counted. */
export function prRows(prs) {
  return prs.filter((p) => p.prState === 'open' || p.ciFailing.length > 0 || p.ciRunning > 0)
}

function ciText(p) {
  if (p.ciFailing.length) return `${p.ciFailing.length} failing${p.ciRunning ? ` · ${p.ciRunning} running` : ''}`
  if (p.ciRunning) return `${p.ciRunning} running`
  return p.ciTotal ? `${p.ciPassed} passed` : 'no checks'
}

export function renderPrs(snap, now) {
  const prs = snap.insight?.prs
  if (prs === null || prs === undefined) return section('prs', 'PRs and CI', '', unavailable('the engine has no local GitHub cache yet'))
  const active = prRows(prs)
  const rest = prs.length - active.length
  const rows = active
    .slice(0, PRS_SHOWN)
    .map((p) => {
      const bad = p.ciFailing.length > 0
      const name = p.prNumber ? `#${p.prNumber} ${p.prTitle}` : p.branch
      return `<li class="kv"><span title="${esc(`${p.slug} · ${p.branch}${p.ciFailing.length ? ` · failing: ${p.ciFailing.join(', ')}` : ''}`)}"><span class="clamp">${esc(name)}</span><span class="fine">${esc(p.slug)}${p.draft ? ' · draft' : ''}</span></span><span class="mono${bad ? ' look' : ''}">${esc(ciText(p))}</span></li>`
    })
    .join('')
  const newest = prs.reduce((m, p) => Math.max(m, p.polledAt ?? 0), 0)
  return section(
    'prs',
    'PRs and CI',
    active.length ? String(active.length) : '',
    `${rows ? `<ul class="kvs">${rows}</ul>` : `<p class="calm">No open PR and no CI running or failing.</p>`}
    ${rest > 0 ? `<p class="fine">${plural(rest, 'other branch', 'other branches')} merged or green, not listed.</p>` : ''}
    <p class="fine">From the engine's local GitHub cache${newest ? `, last polled ${agoMs(newest, now)} ago` : ''}. The panel makes no request.</p>`
  )
}

// ---- machine -------------------------------------------------------------------------------------

export function renderMachine(snap, now) {
  const m = snap.insight?.machine
  if (m === null || m === undefined) return section('machine', 'Machine', '', unavailable('no process-watch report, disk or memory reading'))
  const stale = m.reportAt !== null && now - m.reportAt > REPORT_STALE_MS
  const disks = m.disks
    .map((d) => `<li class="kv"><span title="${esc(d.path)}">Free disk</span><span class="mono${d.level && d.level !== 'ok' ? ' look' : ''}">${esc(d.free || '—')}${d.pct !== null ? ` <span class="muted">· ${d.pct}% used</span>` : ''}${d.level && d.level !== 'ok' ? ` <span class="chip">${esc(d.level)}</span>` : ''}</span></li>`)
    .join('')
  const memory =
    m.memoryFreePct === null
      ? ''
      : `<li class="kv"><span>Free memory</span><span class="mono${m.memoryFreePct < 15 ? ' look' : ''}">${m.memoryFreePct}%${m.memoryFreePct < 15 ? ' <span class="chip">pressure</span>' : ''}</span></li>`
  const leaked = m.orphans.count + m.leaks
  const names = m.orphans.names.length ? ` <span class="muted">· ${esc(m.orphans.names.join(', '))}</span>` : ''
  const procs = m.reportAt === null ? '' : `<li class="kv"><span>Leaked processes</span><span class="mono${leaked ? ' look' : ''}">${leaked ? `${leaked}${names}` : 'none'}</span></li>`
  const breaches = m.breaches
    .slice(0, BREACHES_SHOWN)
    .map((b) => `<li class="kv"><span title="${esc(`${b.name}: ${b.usage}, limit ${b.limit}`)}"><span class="clamp">${esc(b.name)} · ${esc(b.usage)}</span><span class="fine">limit ${esc(b.limit)}</span></span><span class="mono muted">${agoMs(b.ts, now)} ago</span></li>`)
    .join('')
  return section(
    'machine',
    'Machine',
    '',
    `<ul class="kvs">${disks}${memory}${procs}</ul>
    ${breaches ? `<h3 class="sub-head">Recent limit breaches</h3><ul class="kvs">${breaches}</ul>` : ''}
    <p class="fine">${m.reportAt === null ? 'The process watch has not reported.' : `Process watch report ${agoMs(m.reportAt, now)} ago${stale ? ' (stale)' : ''}.`}</p>`
  )
}

// ---- rules ---------------------------------------------------------------------------------------

export function renderRules(snap) {
  const r = snap.insight?.rules
  if (r === null || r === undefined) return section('rules', 'Rules fired today', '', unavailable('the engine did not answer the per-check query'))
  if (!r.top.length) return section('rules', 'Rules fired today', '', `<p class="calm">No rule advised or blocked today.</p>`)
  const rows = r.top
    .slice(0, RULES_SHOWN)
    .map(
      (x) => `<li class="rule-row"><span class="rule-name" title="${esc(x.name)}">${esc(x.name)}</span><span class="mono">${compact(x.fired)}</span><span class="mono">${compact(x.blocked)}</span><span class="mono${x.openMisfires ? ' look' : ''}" title="${esc(`${x.misfires} misfire reports name this rule, ${x.openMisfires} still open`)}">${x.misfires}</span></li>`
    )
    .join('')
  return section(
    'rules',
    'Rules fired today',
    `${compact(r.totalFired)}`,
    `<ul class="rules-table"><li class="rule-row rule-head"><span>Rule</span><span>Fired</span><span>Blocked</span><span>Misfires</span></li>${rows}</ul>
    <p class="fine">Fired = advised + blocked. Misfires = guard false-positive and miss reports naming the rule${r.unassigned ? `; ${plural(r.unassigned, 'report')} name none` : ''}.</p>`
  )
}

export function renderLive(state) {
  const snap = state.snapshot
  const now = state.now
  return [
    safe('Sessions', () => renderSessions(snap, now)),
    safe('Defects', () => renderDefectsCard(snap, now)),
    safe('PRs and CI', () => renderPrs(snap, now)),
    safe('Machine', () => renderMachine(snap, now)),
    safe('Rules', () => renderRules(snap))
  ].join('')
}
