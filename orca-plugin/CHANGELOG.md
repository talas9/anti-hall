# Changelog

## 0.1.0

First release.

- **Simple view:** a health pill (engine up or down, version, whether it matches its plugin), a
  Needs you inbox (holds, owner mailbox, defects awaiting a ruling, new dogfood reports, worktrees
  that are done but not archived) with copy and open actions and read marks, one card per Primary
  with its children, today's counts, and the AFK and auto-update states.
- **Advanced, Live tab:** sessions (context fill, from the statusline file or estimated from the
  last reply's token use, and the newest handover), defects with their fix status, PRs and CI from
  the engine's local GitHub cache (no request is made), the machine (free disk, memory, leaked
  processes from the process watch) and the rules that fired today with misfire counts. Each part
  draws on its own.
- **Advanced view:** guard activity with a 24-hour strip and Report misfire, capacity holds and
  owner-force grants and refusals; defects and dogfood reports with filters; engine health (CPU,
  memory, hook latency, error lines); the mesh queue and heartbeats; each live session's task
  window; a searchable settings list that shows changes from defaults.
- **Status bar item:** `ah ✅ <version> · N need you`; a click opens the panel on the inbox.
- **Read-only.** The worker runs only argv the engine's own registry marks read-only (a test
  checks each one against `commands.toml`), and never the updater. Every change (a setting, AFK, an update or rollback) is a command the
  panel copies for you to run; "Mark read" is kept in the plugin's own storage. Its one Orca action
  is opening a done worktree you click.
- Sample data mode, light and dark themes, keyboard navigation, reduced motion.
