// Small pure helpers shared by the render functions. No DOM, no Orca: testable in Node.

/** Escapes text for HTML element content and attribute values. */
export function esc(value) {
  return String(value ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

/** One word for a POSIX shell: as is when it holds only safe characters, else single-quoted with
 *  every `'` closed, escaped and reopened, so a copied command never runs what a value holds. */
export function shq(value) {
  const w = String(value ?? '')
  return /^[A-Za-z0-9_.,:/@%+=-]+$/.test(w) ? w : `'${w.replace(/'/g, `'\\''`)}'`
}

/** "now", "42s", "8m", "3h", "2d". */
export function ago(seconds) {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds)) return '—'
  const s = Math.max(0, Math.round(seconds))
  if (s < 5) return 'now'
  if (s < 60) return `${s}s`
  if (s < 3600) return `${Math.round(s / 60)}m`
  if (s < 86400) return `${Math.round(s / 3600)}h`
  return `${Math.round(s / 86400)}d`
}

export function agoMs(ts, now) {
  if (!ts) return '—'
  return ago((now - ts) / 1000)
}

/** Clock time for a log row: 14:05. */
export function clock(ts) {
  if (!ts) return '—'
  const d = new Date(ts)
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
}

/** 1.2k, 18k, 3.4M. */
export function compact(n) {
  if (n === null || n === undefined || !Number.isFinite(n)) return '—'
  const a = Math.abs(n)
  if (a < 1000) return String(Math.round(n * 10) / 10)
  if (a < 1e6) return `${Math.round(n / 100) / 10}k`.replace('.0k', 'k')
  return `${Math.round(n / 1e5) / 10}M`.replace('.0M', 'M')
}

export function plural(n, one, many = `${one}s`) {
  return `${n} ${n === 1 ? one : many}`
}

export function shortVersion(v) {
  return v ? String(v).split('+')[0] : '—'
}

/** A running time: "36m", "1h 36m", "2d 3h". */
export function duration(seconds) {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds)) return '—'
  const m = Math.max(0, Math.floor(seconds / 60))
  if (m < 60) return `${m}m`
  const h = Math.floor(m / 60)
  if (h < 24) return m % 60 ? `${h}h ${m % 60}m` : `${h}h`
  return h % 24 ? `${Math.floor(h / 24)}d ${h % 24}h` : `${Math.floor(h / 24)}d`
}

/** A one-line preview without markdown marks: **bold**, `code`, # headings, [text](link), > quotes. */
export function plain(text) {
  return String(text ?? '')
    .replace(/\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/(\*\*|__|\*|_|~~|`)(?=\S)([^]*?\S)\1/g, '$2')
    .replace(/^\s*(#{1,6}|>|[-*+]\s)\s*/, '')
    .replace(/\*\*|`/g, '')
    .trim()
}
