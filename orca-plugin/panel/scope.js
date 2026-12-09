// Scoping the panel to one Orca project (the one in focus) or to all of them. Pure functions, no
// DOM and no Orca calls: main.js feeds in the focused workspace, render.js draws the result.

/** The Orca project of the focused workspace, or null when none is focused or it is unknown.
 *  `ctx` is what `workspace.readContext` / `workspace.changed` give: { workspaceId, branch, displayName }.
 *  `workspace.changed` documents `workspaceId` without saying it is the id `workspace.list` uses, so
 *  a miss falls back to the display name and branch. */
export function activeProject(snap, ctx) {
  if (!snap || !ctx) return null
  const rows = snap.workspaces ?? []
  const row =
    rows.find((w) => ctx.workspaceId && w.id === ctx.workspaceId) ??
    rows.find((w) => ctx.displayName && w.name === ctx.displayName && (!ctx.branch || w.branch === ctx.branch)) ??
    rows.find((w) => ctx.displayName && w.name === ctx.displayName)
  return row ? ((snap.projects ?? []).find((p) => p.id === row.projectId) ?? null) : null
}

/** A folder is inside one of the project's checkouts (or is one). */
export function pathInProject(path, project) {
  if (!path) return false
  return project.paths.some((p) => path === p || path.startsWith(p.endsWith('/') ? p : p + '/'))
}

const nameIn = (name, project) => !!name && project.names.includes(name)

export function cardInProject(card, project) {
  return pathInProject(card.projectPath, project) || nameIn(card.project, project)
}

export function inboxItemInProject(item, project) {
  return pathInProject(item.projectPath, project) || nameIn(item.projectName, project)
}

/** The blocks, defects, dogfood and cards of one project, for the Advanced tabs. Blocks name a
 *  session, not a folder, so they are tied to the project through its agents' ids. */
export function scopeSnapshot(snap, project) {
  if (!project) return snap
  const cards = (snap.cards ?? []).filter((c) => cardInProject(c, project))
  const ids = new Set(cards.flatMap((c) => [c.id, ...(c.children ?? []).map((k) => k.id)]))
  const blocks = (snap.guards?.blocks ?? []).filter((b) => ids.has(b.session) || ids.has(b.agent))
  return {
    ...snap,
    cards,
    inbox: (snap.inbox ?? []).filter((i) => inboxItemInProject(i, project)),
    guards: { ...snap.guards, blocks, strip: hourStrip(blocks, snap.takenAt) },
    // the defect store names a project `<name>-<6 hex>`
    defects: (snap.defects ?? []).filter((d) => nameIn(d.project, project) || nameIn(String(d.project ?? '').replace(/-[0-9a-f]{6,}$/i, ''), project)),
    dogfood: (snap.dogfood ?? []).filter((d) => nameIn(d.project, project)),
    insight: snap.insight
      ? {
          ...snap.insight,
          sessions: snap.insight.sessions ? snap.insight.sessions.filter((s) => pathInProject(s.projectPath, project) || nameIn(s.project, project)) : null,
          prs: snap.insight.prs ? snap.insight.prs.filter((p) => pathInProject(p.root, project)) : null
        }
      : snap.insight,
    plans: (snap.plans ?? []).filter((p) => pathInProject(p.projectPath, project)),
    tasks: { ...snap.tasks, windows: (snap.tasks?.windows ?? []).filter((w) => pathInProject(w.projectPath, project) || nameIn(w.project, project)) },
    today: { ...snap.today, blocks: blocks.filter((b) => b.ts >= startOfDay(snap.takenAt)).length, blocksCapped: false }
  }
}

function startOfDay(ts) {
  const d = new Date(ts)
  d.setHours(0, 0, 0, 0)
  return d.getTime()
}

export function hourStrip(blocks, now, hours = 24) {
  const strip = new Array(hours).fill(0)
  for (const b of blocks) {
    const age = now - b.ts
    if (age < 0 || age >= hours * 3_600_000) continue
    strip[hours - 1 - Math.floor(age / 3_600_000)] += 1
  }
  return strip
}

/** Which project the panel shows: the focused one in "project" scope when it is known, else none (all). */
export function effectiveProject(state) {
  return state.scope === 'project' ? activeProject(state.snapshot, state.focus) : null
}
