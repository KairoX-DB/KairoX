import { describe, expect, it } from 'vitest'
import { daysLeft, expiryState, expiryText, fromDateInput, latestDate, toDateInput } from './expiry.ts'

const DAY = 86_400_000
const now = new Date(2026, 11, 14, 10, 0).getTime()

describe('API key expiry', () => {
  it('classifies keys', () => {
    expect(expiryState(undefined, now)).toBe('never')
    expect(expiryState(null, now)).toBe('never')
    expect(expiryState(now - 1, now)).toBe('expired')
    expect(expiryState(now + 3 * DAY, now)).toBe('soon')
    expect(expiryState(now + 14 * DAY, now)).toBe('soon')
    expect(expiryState(now + 15 * DAY, now)).toBe('ok')
  })

  it('says it in words', () => {
    expect(expiryText(undefined, now)).toBe('Never expires')
    expect(expiryText(now + 2.5 * DAY, now)).toMatch(/^Expires in 3 days/)
    expect(expiryText(now + 0.5 * DAY, now)).toMatch(/^Expires in 1 day \(/)
    expect(expiryText(now - DAY, now)).toMatch(/^Expired /)
    expect(daysLeft(now - DAY, now)).toBe(0)
  })

  it('converts date inputs', () => {
    expect(toDateInput(now)).toBe('2026-12-14')
    const end = fromDateInput('2026-12-20')!
    expect(toDateInput(end)).toBe('2026-12-20')
    expect(new Date(end).getHours()).toBe(23)
    expect(fromDateInput('')).toBeNull()
    expect(fromDateInput('20.12.2026')).toBeNull()
    expect(latestDate(0, now)).toBeUndefined()
    expect(latestDate(30, now)).toBe('2027-01-12')
    expect(fromDateInput(latestDate(30, now)!)! - now).toBeLessThanOrEqual(30 * DAY)
  })
})
