import { describe, expect, it } from 'vitest'
import { actionText, alarmState, duration, reading, setAside } from './alarm.ts'

describe('alarms', () => {
  it('says the state in words', () => {
    expect(alarmState({ active: true, acknowledged: false })).toEqual({ text: 'Active, not acknowledged', tone: 'danger' })
    expect(alarmState({ active: true, acknowledged: true }).text).toBe('Active')
    // Nobody said whether it was acknowledged: don't claim that it wasn't.
    expect(alarmState({ active: true, acknowledged: null }).text).toBe('Active')
    expect(alarmState({ active: false, acknowledged: false }).text).toBe('Cleared, not acknowledged')
    expect(alarmState({}).text).toBe('State unknown')
    expect(setAside({ shelved: true })).toBe('Shelved')
    expect(setAside({ shelved: null, suppressed: false })).toBeNull()
  })

  it('names the steps', () => {
    expect(actionText('raised')).toBe('Raised')
    expect(actionText('out_of_service')).toBe('Out of service')
    expect(actionText(undefined)).toBe('State reported')
  })

  it('writes durations and readings', () => {
    expect([0.2, 1, 59.6, 90, 3600, 3601, 90061].map(duration)).toEqual([
      'under 1 s', '1 s', '1 min', '1 min 30 s', '1 h', '1 h', '1 d 1 h',
    ])
    expect(reading({ value: 412.5, limit: 400, unit: '°C' })).toBe('412.5 °C (limit 400)')
    expect(reading({ value: 0 })).toBe('0')
    expect(reading({ limit: 0, unit: 'bar' })).toBe('limit 0 bar')
    expect(reading({ value: null })).toBe('')
  })
})
