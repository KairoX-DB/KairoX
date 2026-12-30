import type { EventRecord } from '../api/client.ts'
import { csvCell } from '../security/csv.ts'

/** Local date and time to the millisecond: many events share a second. */
export function eventTime(iso: string) {
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return iso
  return `${d.toLocaleDateString()} ${d.toLocaleTimeString(undefined, { hour12: false })}.${String(d.getMilliseconds()).padStart(3, '0')}`
}

/** What an event is called on a chart, where there is room for a few words. */
export const eventTitle = (e: EventRecord) => e.message || e.type || e.category || e.source || 'Event'

const FIELDS = ['time', 'stream', 'id', 'source', 'category', 'type', 'severity', 'message', 'value', 'user', 'station'] as const

/** One line per event, times as sent (UTC, microseconds), extra fields as JSON in the last column. */
export function csv(events: EventRecord[]) {
  const rows = events.map((e) =>
    [...FIELDS.map((f) => String(e[f] ?? '')), e.attributes ? JSON.stringify(e.attributes) : ''].map(csvCell).join(','),
  )
  return [[...FIELDS, 'attributes'].join(','), ...rows].join('\r\n')
}
