import type { Option } from '../components/Combobox.tsx'

/** Browsers still list some zones under the name they had before the city was renamed. */
const RENAMED: Record<string, string> = {
  'Africa/Asmera': 'Africa/Asmara',
  'America/Buenos_Aires': 'America/Argentina/Buenos_Aires',
  'America/Catamarca': 'America/Argentina/Catamarca',
  'America/Coral_Harbour': 'America/Atikokan',
  'America/Cordoba': 'America/Argentina/Cordoba',
  'America/Godthab': 'America/Nuuk',
  'America/Indianapolis': 'America/Indiana/Indianapolis',
  'America/Jujuy': 'America/Argentina/Jujuy',
  'America/Louisville': 'America/Kentucky/Louisville',
  'America/Mendoza': 'America/Argentina/Mendoza',
  'Asia/Calcutta': 'Asia/Kolkata',
  'Asia/Katmandu': 'Asia/Kathmandu',
  'Asia/Rangoon': 'Asia/Yangon',
  'Asia/Saigon': 'Asia/Ho_Chi_Minh',
  'Atlantic/Faeroe': 'Atlantic/Faroe',
  'Europe/Kiev': 'Europe/Kyiv',
  'Pacific/Enderbury': 'Pacific/Kanton',
  'Pacific/Ponape': 'Pacific/Pohnpei',
  'Pacific/Truk': 'Pacific/Chuuk',
}

/** A zone's name in one style: "India Standard Time", "IST", "GMT+5:30". */
function name(zone: string, locale: string, timeZoneName: 'long' | 'short' | 'longOffset', at: Date): string {
  try {
    const parts = new Intl.DateTimeFormat(locale, { timeZone: zone, timeZoneName }).formatToParts(at)
    return parts.find((p) => p.type === 'timeZoneName')?.value ?? ''
  } catch {
    return ''
  }
}

/** A browser knows the short name (IST, CET, AEST) only in the zone's own region. */
const LOCALES = ['en-US', 'en-IN', 'en-GB', 'en-AU', 'en-ZA']

/** The options for these zones: this computer's zone first, then UTC (the default, an empty value). */
export function timeZoneOptions(listed: string[], here: string, at = new Date()): Option[] {
  const zones = new Set(listed.map((z) => RENAMED[z] ?? z))
  const own = RENAMED[here] ?? here
  if (own) zones.delete(own)
  zones.delete('UTC')
  const option = (zone: string, note = ''): Option => {
    const long = name(zone, 'en-US', 'long', at)
    const short = [...new Set(LOCALES.map((l) => name(zone, l, 'short', at)))].filter((s) => /^[A-Z]{2,5}$/.test(s))
    const offset = name(zone, 'en-US', 'longOffset', at).replace('GMT', '') || '+00:00'
    const old = Object.keys(RENAMED).find((k) => RENAMED[k] === zone)
    return {
      value: zone,
      // The difference to UTC today (daylight saving time included).
      label: `${zone} (${offset})`,
      hint: [/^GMT/.test(long) ? '' : long, ...short, note].filter(Boolean).join(' · '),
      // "new york" finds New_York, "+530" finds +05:30, and the old name still finds the zone.
      keywords: [zone.replaceAll('_', ' '), offset.replace(/([+-])0/, '$1'), offset.replace(/([+-])0?(\d+):/, '$1$2'), old].filter(Boolean).join(' '),
    }
  }
  return [
    ...(own && own !== 'UTC' ? [option(own, 'this computer')] : []),
    { value: '', label: 'UTC (+00:00)', hint: 'Default' },
    ...[...zones].sort().map((z) => option(z)),
  ]
}

let all: Option[] | undefined

/** Every time zone this browser knows. Made once, when first needed: it takes a moment. */
export function allTimeZones(): Option[] {
  if (!all) {
    let listed: string[] = []
    let here = ''
    try {
      listed = Intl.supportedValuesOf('timeZone')
      here = new Intl.DateTimeFormat().resolvedOptions().timeZone
    } catch {
      // An old browser: UTC only.
    }
    all = timeZoneOptions(listed, here)
  }
  return all
}

/** This computer's time zone; empty for UTC. */
export function ownTimeZone(): string {
  try {
    const zone = new Intl.DateTimeFormat().resolvedOptions().timeZone
    const own = RENAMED[zone] ?? zone
    return own === 'UTC' ? '' : own
  } catch {
    return ''
  }
}
