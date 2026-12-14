// API key expiry: how the API keys page shows and edits it.

const DAY = 86_400_000
/** The API keys page warns this many days before a key expires. */
export const WARN_DAYS = 14

export type ExpiryState = 'never' | 'ok' | 'soon' | 'expired'

/** Whether a key never expires, is fine, expires within WARN_DAYS, or has expired. */
export function expiryState(expires: number | null | undefined, now: number = Date.now()): ExpiryState {
  if (expires === null || expires === undefined) return 'never'
  if (expires <= now) return 'expired'
  return expires - now <= WARN_DAYS * DAY ? 'soon' : 'ok'
}

/** Whole days left, rounded up (0 when expired). */
export function daysLeft(expires: number, now: number = Date.now()): number {
  return Math.max(0, Math.ceil((expires - now) / DAY))
}

const pad = (n: number) => String(n).padStart(2, '0')

/** `yyyy-mm-dd` of a time, in the browser's time zone (for `<input type="date">`). */
export function toDateInput(ms: number): string {
  const d = new Date(ms)
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`
}

/** The end of the day `yyyy-mm-dd` (23:59:59.999, browser time zone), or null for an empty or bad date. */
export function fromDateInput(s: string): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(s.trim())
  if (!m) return null
  const d = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]), 23, 59, 59, 999)
  return Number.isNaN(d.getTime()) ? null : d.getTime()
}

/** The last date a new key may expire on (`yyyy-mm-dd`), or undefined without a longest key life. */
export function latestDate(maxDays: number, now: number = Date.now()): string | undefined {
  // The server counts from now; the end of the previous day is always within.
  return maxDays > 0 ? toDateInput(now + maxDays * DAY - DAY) : undefined
}

/** Plain words for the API keys page. */
export function expiryText(expires: number | null | undefined, now: number = Date.now()): string {
  const s = expiryState(expires, now)
  if (s === 'never' || expires === null || expires === undefined) return 'Never expires'
  const date = new Date(expires).toLocaleDateString()
  if (s === 'expired') return `Expired ${date}`
  const n = daysLeft(expires, now)
  return s === 'soon' ? `Expires in ${n} day${n === 1 ? '' : 's'} (${date})` : `Expires ${date}`
}

/** The first date a key may expire on: tomorrow (`yyyy-mm-dd`). */
export function earliestDate(now: number = Date.now()): string {
  return toDateInput(now + DAY)
}
