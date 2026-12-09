// Sample data for trying the panel and for screenshots. Everything here is invented: the projects,
// agents, sessions, defects and messages are made up and match no real install.
import type { Pulse, Snapshot } from '../shared/types.ts'

const MIN = 60_000
const HOUR = 60 * MIN

export function demoSnapshot(now: number): Snapshot {
  const t = (ms: number) => now - ms
  const strip = [0, 1, 0, 0, 2, 1, 0, 0, 0, 1, 3, 2, 4, 1, 0, 2, 5, 3, 2, 6, 4, 3, 2, 3]
  return {
    mode: 'demo',
    takenAt: now,
    engine: {
      health: 'ok',
      tone: 'ok',
      headline: 'Running',
      version: '0.3.46',
      pluginVersion: '0.310.0',
      inStep: true,
      latest: 'not available',
      running: true,
      degraded: false,
      breakerOpen: false,
      crashloop: false,
      uptimeS: 5 * 3600 + 22 * 60,
      breached: [],
      heartbeatAgeS: 2
    },
    harnesses: [
      { name: 'orca', active: true, detected: true, state: 'loaded', trusted: true },
      { name: 'devswarm', active: false, detected: false, state: 'loaded', trusted: true }
    ],
    cards: [
      {
        id: 'p-aurora',
        role: 'Primary',
        kind: 'workspace',
        project: 'aurora-checkout',
        title: null,
        projectPath: '/work/aurora-checkout',
        card: 'working',
        outcome: '2 commits · 41 tests passed · 2 agents working',
        ageS: 14,
        children: [
          { id: 'c1', role: 'subagent', label: 'Fix the cart total rounding', state: 'running', lastOutputS: 9, toolCalls: 37 },
          { id: 'c2', role: 'codex', label: 'Review the payment retry PR', state: 'running', lastOutputS: 41, toolCalls: 12 },
          { id: 'c3', role: 'subagent', label: 'Map the coupon code paths', state: 'done', lastOutputS: 900, toolCalls: 58 }
        ],
        earlierChildren: 4,
        flags: [],
        tokens: 412_000,
        startedAt: t(96 * MIN)
      },
      {
        id: 'p-ledger',
        role: 'Primary',
        kind: 'main',
        project: 'ledger-sync',
        title: null,
        projectPath: '/work/ledger-sync',
        card: 'stuck',
        outcome: 'waiting on a reply for 18 min',
        ageS: 18 * 60,
        children: [{ id: 'c4', role: 'subagent', label: 'Backfill the March exports', state: 'waiting', lastOutputS: 19 * 60, toolCalls: 88 }],
        earlierChildren: 1,
        flags: ['watcher_missing'],
        tokens: 1_180_000,
        startedAt: t(3 * HOUR + 10 * MIN)
      },
      {
        id: 'p-docs',
        role: 'Primary',
        kind: 'workspace',
        project: 'docs-site',
        title: null,
        projectPath: '/work/docs-site',
        card: 'idle',
        outcome: '1 commit · turn ended',
        ageS: 42 * 60,
        children: [],
        earlierChildren: 2,
        flags: [],
        tokens: 96_000,
        startedAt: t(70 * MIN)
      },
      {
        id: 'w-search',
        role: 'Primary',
        kind: 'worktree',
        project: 'search-ranking',
        title: null,
        projectPath: '/work/search-ranking',
        card: 'done-unarchived',
        outcome: 'done on feat/ranking-boost',
        ageS: null,
        children: [],
        earlierChildren: 0,
        flags: []
      }
    ],
    inbox: [
      {
        id: 'hold:demo1',
        kind: 'hold',
        priority: 0,
        title: 'Held: script:deploy',
        detail: 'PreToolUse waited because no check could decide it',
        ts: t(6 * MIN),
        projectPath: null,
        projectName: null,
        ownerAction: false,
        body: 'script:deploy (PreToolUse) waited because no check could decide it.',
        sender: null,
        seq: null,
        action: null
      },
      {
        id: 'mail:/work/aurora-checkout:demo',
        kind: 'consent',
        priority: 1,
        title: 'Can I run the March backfill against production now?',
        detail: 'from ledger-sync',
        ts: t(5 * MIN),
        projectPath: '/work/aurora-checkout',
        projectName: 'aurora-checkout',
        ownerAction: true,
        body: 'Can I run the March backfill against production now? It rewrites 40k ledger rows.',
        sender: 'ledger-sync',
        seq: 2850,
        action: null
      },
      {
        id: 'defect:7c1e09a4b2d3',
        kind: 'defect',
        priority: 2.1,
        title: 'P1 guard-false-positive in task-guard',
        detail: 'Defect 7c1e09a4b2d3 from aurora-checkout awaits a ruling',
        ts: t(2 * HOUR),
        projectPath: null,
        projectName: 'aurora-checkout',
        ownerAction: false,
        body: 'Class: guard-false-positive\nComponent: task-guard\nSeverity: p1\nStatus: open\nProject: aurora-checkout',
        sender: null,
        seq: null,
        action: null
      },
      {
        id: 'dogfood:demo1',
        kind: 'dogfood',
        priority: 3,
        title: 'claim-evidence: flagged a quoted test name as an unverified claim',
        detail: 'Primary of ledger-sync · ledger-sync',
        ts: t(3 * HOUR),
        projectPath: null,
        projectName: 'ledger-sync',
        ownerAction: false,
        body: 'claim-evidence: flagged a quoted test name as an unverified claim',
        sender: null,
        seq: null,
        action: null
      },
      {
        id: 'done:w-search',
        kind: 'done-worktree',
        priority: 4,
        title: 'search-ranking is done but not archived',
        detail: 'Branch feat/ranking-boost',
        ts: 0,
        projectPath: null,
        projectName: 'search-ranking',
        ownerAction: false,
        body: 'Branch feat/ranking-boost is finished and still open in Orca.',
        sender: null,
        seq: null,
        action: { type: 'open', label: 'Open worktree', workspaceId: 'w-search' }
      }
    ],
    today: { merged: null, open: null, blocks: 27, blocksCapped: false },
    afk: { on: false, since: null },
    partial: { agents: false, inbox: false, dogfood: false, grants: false, defects: false },
    versions: { plugin: '0.1.0', engine: '0.3.46', client: '0.310.0' },
    update: { engine: null, client: '0.311.0', checkedAt: now - 5 * MIN },
    updateCheck: { checkedAt: now - 20 * MIN, version: '0.3.46', tag: 'ah-engine-v0.3.46', assetAvailable: true, error: null },
    projects: [
      { id: 'pr-aurora', name: 'aurora-checkout', paths: ['/work/aurora-checkout'], names: ['aurora-checkout'] },
      { id: 'pr-ledger', name: 'ledger-sync', paths: ['/work/ledger-sync'], names: ['ledger-sync'] },
      { id: 'pr-docs', name: 'docs-site', paths: ['/work/docs-site'], names: ['docs-site'] }
    ],
    workspaces: [
      { id: 'w-aurora', name: 'aurora-checkout', branch: 'main', projectId: 'pr-aurora' },
      { id: 'w-ledger', name: 'ledger-sync', branch: 'main', projectId: 'pr-ledger' },
      { id: 'w-docs', name: 'docs-site', branch: 'main', projectId: 'pr-docs' }
    ],
    quick: [
      { key: 'autoHandover.enabled', section: 'autoHandover', type: 'boolean', value: true, defaultValue: true, source: 'default', safety: false, advanced: false, label: 'Auto-handover', state: 'ok' },
      { key: 'autoHandover.pct', section: 'autoHandover', type: 'number', value: 90, defaultValue: 93, source: 'file', safety: false, advanced: false, label: 'Auto-handover at %', state: 'ok' },
      { key: 'nudges.enabled', section: 'nudges', type: 'boolean', value: true, defaultValue: true, source: 'default', safety: false, advanced: false, label: 'Nudges', state: 'ok' },
      { key: 'jev.enabled', section: 'jev', type: 'boolean', value: false, defaultValue: false, source: 'default', safety: false, advanced: false, label: 'Jev', state: 'ok' }
    ],
    guards: {
      blocks: [
        { ts: t(3 * MIN), guard: 'claim-evidence-guard', rule: 'claim-evidence-guard', event: 'Stop', tool: '', reason: 'claim check: your reply makes an unverified claim ("should work").', repeat: 0, session: 's1', agent: '' },
        { ts: t(11 * MIN), guard: 'git', rule: 'git', event: 'PreToolUse', tool: 'Bash', reason: 'force push to a shared branch is blocked. Push a new branch instead.', repeat: 2, session: 's2', agent: 'a7' },
        { ts: t(26 * MIN), guard: 'task-guard', rule: 'task-guard', event: 'Stop', tool: '', reason: 'idle tasks check: blocker lapsed, not missing: #4, #9.', repeat: 0, session: 's1', agent: '' },
        { ts: t(48 * MIN), guard: 'broad-kill-guard', rule: 'broad-kill-guard', event: 'PreToolUse', tool: 'Bash', reason: 'a pattern kill can stop other people’s processes. Kill by PID.', repeat: 0, session: 's3', agent: 'a2' },
        { ts: t(2 * HOUR), guard: 'edit-guard', rule: 'edit-guard', event: 'PreToolUse', tool: 'Edit', reason: 'this file is generated; edit its source instead.', repeat: 0, session: 's2', agent: '' },
        { ts: t(4 * HOUR), guard: 'claim-evidence-guard', rule: 'claim-evidence-guard', event: 'Stop', tool: '', reason: 'claim check: "all tests pass" needs the test output.', repeat: 1, session: 's1', agent: '' }
      ],
      strip,
      holds: [
        { ts: t(6 * MIN), event: 'PreToolUse', what: 'script:deploy' },
        { ts: t(34 * MIN), event: 'PreToolUse', what: 'script:gh-remote-change' }
      ],
      holdWindowMin: 60
    },
    ownerForce: {
      grants: [
        { ts: t(22 * MIN), code: 'used', call: ['workspace', 'archive', '--id', 'w-old'], folder: 'aurora-checkout', session: 's1' },
        { ts: t(23 * MIN), code: 'minted', call: ['workspace', 'archive', '--id', 'w-old'], folder: 'aurora-checkout', session: 's1' },
        { ts: t(5 * HOUR), code: 'minted', call: ['config', 'heal'], folder: 'docs-site', session: 's4' }
      ],
      refusals: [
        { reason: 'notice_turn', count: 12 },
        { reason: 'child', count: 4 },
        { reason: 'spent', count: 1 }
      ],
      refusalsTotal: 17
    },
    mesh: {
      projects: [
        {
          folder: 'aurora-checkout',
          name: 'aurora-checkout',
          state: 'ok',
          boxes: [
            { id: 'ws-cart', label: 'cart-rounding', unread: 3, count: 14, needsReply: 1, lastTs: t(4 * MIN), lastSender: 'primary', title: 'cart-rounding', live: true, ended: null },
            { id: 'ws-retry', label: 'payment-retry', unread: 1, count: 6, needsReply: 0, lastTs: t(31 * MIN), lastSender: 'ws-cart', title: 'payment-retry', live: true, ended: null },
            { id: 'ws-old', label: 'legacy-import', unread: 2, count: 5, needsReply: 1, lastTs: t(40 * 24 * HOUR), lastSender: 'primary', title: 'legacy-import', live: false, ended: 'archived' }
          ],
          owner: { unread: 3, needsYou: 1, notes: 2 },
          broadcastUnread: 5
        }
      ],
      heartbeats: [
        { id: 'ws-cart', project: 'cart-rounding', state: 'running', hostState: 'busy', lastOutputS: 9 },
        { id: 'ws-retry', project: 'payment-retry', state: 'running', hostState: 'busy', lastOutputS: 41 },
        { id: 'ws-docs', project: 'docs-site', state: 'waiting', hostState: 'idle', lastOutputS: 42 * 60 }
      ]
    },
    tasks: {
      available: true,
      note: null,
      windows: [
        {
          session: 's1',
          project: 'aurora-checkout',
          projectPath: '/work/aurora-checkout',
          updatedAt: t(2 * MIN),
          active: [
            { id: '3', content: 'Fix cart total rounding for 3-decimal currencies', status: 'in_progress', owner: 'cart-fixer', blockedOn: null },
            { id: '5', content: 'Review the payment retry PR', status: 'in_progress', owner: 'reviewer', blockedOn: null },
            { id: '7', content: 'Ship coupon stacking behind a flag', status: 'pending', owner: '', blockedOn: 'waits on the PR review' },
            { id: '8', content: 'Write the release note', status: 'pending', owner: '', blockedOn: null }
          ],
          backlog: 3,
          completed: 6
        },
        {
          session: 's2',
          project: 'ledger-sync',
          projectPath: '/work/ledger-sync',
          updatedAt: t(19 * MIN),
          active: [{ id: '1', content: 'Backfill the March exports', status: 'in_progress', owner: 'backfill', blockedOn: null }],
          backlog: 0,
          completed: 2
        }
      ]
    },
    defects: [
      { fp: '7c1e09a4b2d3', project: 'aurora-checkout', cls: 'guard-false-positive', sev: 'p1', status: 'open', lastSeen: t(2 * HOUR), reportedAt: t(2 * HOUR), component: 'task-guard', awaitingRuling: true },
      { fp: '3a9f20c18e77', project: 'ledger-sync', cls: 'messaging', sev: 'p2', status: 'open', lastSeen: t(9 * HOUR), reportedAt: t(30 * HOUR), component: 'mesh', awaitingRuling: false },
      { fp: 'e41b7d0c9a12', project: 'docs-site', cls: 'hook-crash', sev: 'p0', status: 'fixed', lastSeen: t(30 * HOUR), reportedAt: t(50 * HOUR), component: 'hooks', awaitingRuling: false }
    ],
    dogfood: [
      { id: 'demo1', ts: t(3 * HOUR), project: 'ledger-sync', from: 'Primary of ledger-sync', check: 'claim-evidence', text: 'flagged a quoted test name as an unverified claim' },
      { id: 'demo2', ts: t(26 * HOUR), project: 'aurora-checkout', from: 'reviewer', check: 'disk-usage', text: 'work folder is large; nothing deleted' }
    ],
    insight: {
      sessions: [
        { session: '5b1f0c2e-0000-4000-8000-00000000a001', project: 'aurora-checkout', projectPath: '/work/aurora-checkout', contextPct: 82, contextAt: t(2 * MIN), contextSource: 'transcript', handover: { date: '2026-12-04', seq: 2, summary: 'Checkout totals fixed; coupon edge case still open; tests green', tags: ['checkout'] } },
        { session: '5b1f0c2e-0000-4000-8000-00000000a002', project: 'ledger-sync', projectPath: '/work/ledger-sync', contextPct: 41, contextAt: t(1 * MIN), contextSource: 'statusline', handover: null }
      ],
      prs: [
        { root: '/work/aurora-checkout', slug: 'example-org/aurora-checkout', branch: 'fix-coupon-rounding', prNumber: 118, prState: 'open', prTitle: 'Round coupon totals half-up', draft: false, ciFailing: ['unit-tests'], ciRunning: 1, ciPassed: 6, ciTotal: 8, polledAt: t(3 * MIN) },
        { root: '/work/ledger-sync', slug: 'example-org/ledger-sync', branch: 'backfill-march', prNumber: 42, prState: 'open', prTitle: 'Backfill the March exports', draft: true, ciFailing: [], ciRunning: 0, ciPassed: 5, ciTotal: 5, polledAt: t(4 * MIN) }
      ],
      machine: {
        disks: [{ path: '/work', free: '162.0 GB', level: 'ok', pct: 17 }],
        memoryFreePct: 58,
        orphans: { count: 0, names: [] },
        leaks: 0,
        breaches: [{ kind: 'memory', name: 'rustc', usage: '5744 MB memory', limit: '4096 MB', ts: t(3 * HOUR) }],
        reportAt: t(1 * MIN)
      },
      rules: {
        top: [
          { name: 'task-guard', kind: 'check', fired: 1065, blocked: 49, advised: 1016, misfires: 4, openMisfires: 1 },
          { name: 'tasklist-hygiene', kind: 'check', fired: 1002, blocked: 63, advised: 939, misfires: 1, openMisfires: 0 },
          { name: 'engine-role-note', kind: 'check', fired: 493, blocked: 0, advised: 493, misfires: 0, openMisfires: 0 }
        ],
        unassigned: 3,
        totalFired: 2560
      }
    },
    diagnostics: {
      cpuPct: 4.2,
      cpuBudgetPct: 10,
      memMb: 96,
      memBudgetMb: 150,
      hookP50Ms: 12.4,
      hookP95Ms: 61,
      requests: 18420,
      blocksTotal: 1312,
      advisoriesTotal: 20511,
      errors: [{ ts: t(41 * MIN), kind: 'client_fail', code: 'PostToolUse', detail: 'reply write failed: the client had gone' }]
    },
    settings: [
      { key: 'engine.autoUpdate', section: 'engine', type: 'string', value: 'stable', defaultValue: 'off', source: 'file', safety: false, advanced: false },
      { key: 'afk.enabled', section: 'afk', type: 'boolean', value: false, defaultValue: true, source: 'file', safety: false, advanced: false },
      { key: 'autoHandover.pct', section: 'autoHandover', type: 'number', value: 90, defaultValue: 93, source: 'file', safety: false, advanced: false },
      { key: 'guards.mergeGate', section: 'guards', type: 'boolean', value: true, defaultValue: false, source: 'file', safety: true, advanced: false },
      { key: 'safety.gitGuard', section: 'safety', type: 'boolean', value: true, defaultValue: true, source: 'default', safety: true, advanced: false },
      { key: 'nudges.enabled', section: 'nudges', type: 'boolean', value: true, defaultValue: true, source: 'default', safety: false, advanced: false },
      { key: 'jev.enabled', section: 'jev', type: 'boolean', value: false, defaultValue: false, source: 'default', safety: false, advanced: false }
    ],
    sources: [{ name: 'sample data', state: 'ok', ms: 0 }],
    ah: { since: startOfUtcDay(now), checks: 48210, blocked: 27, warned: 312, passed: 47340, skipped: 520, failed: 11, claimsFlagged: 41 },
    agentBudget: { tokens: 1_000_000, cacheReadPct: 10 },
    plans: [
      { session: 's1', projectPath: '/work/aurora-checkout', done: 25, total: 53, window: 3, blocked: 15, backlog: 10, next: 'Fix cart total rounding for 3-decimal currencies', updatedAt: now - 2 * MIN }
    ]
  }
}

function startOfUtcDay(now: number): number {
  return Math.floor(now / 86_400_000) * 86_400_000
}

export function demoPulse(): Pulse {
  return { health: 'ok', tone: 'ok', version: '0.3.46', needsYou: 1, held: 2 }
}

/** Nine long-named workspaces of one project and a mailbox of four, for checking that nothing runs
 *  past the panel's edge at narrow widths. Invented, like the rest of the sample data. */
export function busySnapshot(now: number): Snapshot {
  const base = demoSnapshot(now)
  const slugs: [string, string, 'working' | 'idle' | 'stuck'][] = [
    ['fl-compact-tab-header', 'Compact the tab header', 'working'],
    ['fl-support-email-device-plan-details', 'Support email: device and plan details', 'working'],
    ['fl-harbor-app-iphone-duo-adaptation-vertical-side-by-side-layout', 'iPhone Duo adaptation: vertical side-by-side layout', 'stuck'],
    ['x-inactive-cleanup-finish-orca', 'Finish the inactive-account cleanup', 'working'],
    ['fl-harbor-app-fix-v5-ios-main-thread-hangs-from-first-frame', 'Fix v5 iOS main-thread hangs from the first frame', 'working'],
    ['harbor', 'harbor', 'idle'],
    ['x-autoban-drop-numeric-exempt', 'Autoban: drop the numeric exemption', 'idle'],
    ['fl-harbor-app-restore-friends-grid-over-scroll-so-the-header-stays', 'Restore friends grid over-scroll', 'idle'],
    ['fl-harbor-app-now-next-drawer-cannot-be-dismissed-by-swipe', 'Now/next drawer cannot be dismissed by swipe', 'idle']
  ]
  base.cards = slugs.map(([slug, title, card], i) => ({
    id: `sc-${i}`,
    role: 'Primary' as const,
    kind: 'workspace',
    project: slug,
    title,
    projectPath: `/work/harbor/${slug}`,
    card,
    outcome: '3 commits · 4 tests passed',
    ageS: 30 + i * 90,
    children: [],
    earlierChildren: 0,
    flags: []
  }))
  base.projects = [{ id: 'pr-harbor', name: 'harbor', paths: ['/work/harbor'], names: ['harbor', ...slugs.map((x) => x[0])] }]
  base.workspaces = slugs.map(([slug], i) => ({ id: `w-sc-${i}`, name: slug, branch: 'main', projectId: 'pr-harbor' }))
  const ask = (n: number, needs: boolean, sender: string, body: string) => ({
    id: `mail:/work/harbor:m${n}`,
    kind: (needs ? 'consent' : 'message') as 'consent' | 'message',
    priority: needs ? 1 : 2.9,
    title: body.split('\n')[0]!,
    detail: `from ${sender}`,
    ts: now - n * 4 * MIN,
    projectPath: '/work/harbor',
    projectName: 'harbor',
    ownerAction: needs,
    body,
    sender,
    seq: 3000 + n,
    action: null
  })
  base.inbox = [
    ask(1, true, 'Fix v5 iOS main-thread hangs from the first frame', 'May I force-push the rebased branch fl-harbor-app-fix-v5-ios-main-thread-hangs-from-first-frame?\nIt rewrites 3 commits.'),
    ask(2, true, 'Finish the inactive-account cleanup', 'The cleanup needs your yes before it disables the 30-day notice batch.'),
    ask(3, false, 'the anti-hall engine', 'owner force minted: settings set autoUpdate stable'),
    ask(4, false, 'harbor', 'Status: every check is green')
  ]
  base.engine = { ...base.engine, tone: 'warn', health: 'degraded', headline: 'Running, over its mem budget', breached: ['mem'] }
  base.update = { engine: null, client: null, checkedAt: null }
  return base
}
