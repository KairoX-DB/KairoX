import type { AlarmFlag } from '../api/client.ts'

type Flags = Partial<Record<AlarmFlag, boolean | null>>

/** Why operators don't see an alarm for now, or null. */
export function setAside(a: Flags): string | null {
  if (a.shelved) return 'Shelved'
  if (a.suppressed) return 'Suppressed'
  if (a.out_of_service) return 'Out of service'
  return null
}

/** The state in words, and how loud to show it. */
export function alarmState(a: Flags): { text: string; tone: 'danger' | 'warning' | 'secondary' } {
  const unseen = a.acknowledged === false
  if (a.active) return unseen ? { text: 'Active, not acknowledged', tone: 'danger' } : { text: 'Active', tone: 'warning' }
  if (a.active === false) return { text: unseen ? 'Cleared, not acknowledged' : 'Cleared', tone: 'secondary' }
  return { text: unseen ? 'Not acknowledged' : 'State unknown', tone: 'secondary' }
}

const ACTIONS: Record<string, string> = { out_of_service: 'Out of service', in_service: 'Back in service', lost: 'No longer reported' }

export function actionText(action: string | null | undefined): string {
  if (!action) return 'State reported'
  return ACTIONS[action] ?? action.charAt(0).toUpperCase() + action.slice(1)
}

/** `90` as "1 min 30 s": the two largest units. */
export function duration(seconds: number): string {
  if (seconds < 1) return 'under 1 s'
  let rest = Math.round(seconds)
  const parts: string[] = []
  for (const [size, unit] of [[86400, 'd'], [3600, 'h'], [60, 'min'], [1, 's']] as const) {
    const n = Math.floor(rest / size)
    rest -= n * size
    if (n) parts.push(`${n} ${unit}`)
    else if (parts.length) break
    if (parts.length === 2) break
  }
  return parts.join(' ')
}

/** The reading and its limit, such as "412.5 °C (limit 400)". */
export function reading(a: { value?: unknown; limit?: unknown; unit?: string | null }): string {
  const has = (v: unknown) => v !== undefined && v !== null
  const unit = a.unit ? ` ${a.unit}` : ''
  if (has(a.value)) return `${String(a.value)}${unit}${has(a.limit) ? ` (limit ${String(a.limit)})` : ''}`
  return has(a.limit) ? `limit ${String(a.limit)}${unit}` : ''
}
