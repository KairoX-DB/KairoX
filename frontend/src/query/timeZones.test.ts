import { describe, expect, it } from 'vitest'
import { filterOptions } from '../components/Combobox.tsx'
import { timeZoneOptions } from './timeZones.ts'

const at = new Date('2026-12-28T00:00:00Z')
const listed = ['America/New_York', 'Asia/Calcutta', 'Asia/Karachi', 'Europe/Berlin', 'Europe/Istanbul', 'Indian/Maldives']

describe('time zones', () => {
  const options = timeZoneOptions(listed, '', at)
  const first = (typed: string) => filterOptions(options, typed)[0]?.value

  it('finds India by city, country, short name and offset', () => {
    // Chrome lists it only as Asia/Calcutta.
    for (const typed of ['kolkata', 'India', 'IST', 'calcutta', '+05:30', '+530', '+5:30']) expect(first(typed), typed).toBe('Asia/Kolkata')
  })

  it('finds a city typed with a space', () => expect(first('new york')).toBe('America/New_York'))

  it('puts this computer first, then UTC as the default', () => {
    const [own, utc, ...rest] = timeZoneOptions(listed, 'Asia/Calcutta', at)
    expect(own.value).toBe('Asia/Kolkata')
    expect(own.label).toBe('Asia/Kolkata (+05:30)')
    expect(own.hint).toBe('India Standard Time · IST · this computer')
    expect(utc).toMatchObject({ value: '', label: 'UTC (+00:00)' })
    expect(rest.map((o) => o.value)).toEqual(['America/New_York', 'Asia/Karachi', 'Europe/Berlin', 'Europe/Istanbul', 'Indian/Maldives'])
  })
})
