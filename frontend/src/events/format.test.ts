import { expect, it } from 'vitest'
import { csv, eventTime } from './format.ts'

it('writes one line per event and keeps microseconds', () => {
  const text = csv([
    { stream: 's', id: '1', time: '2026-12-29T08:30:00.125001Z', message: 'Hot, "very"', severity: 900, attributes: { old: 1 } },
    { stream: 's', id: '2', time: '2026-12-29T08:30:01Z', message: '=1+1' },
  ])
  const lines = text.split('\r\n')
  expect(lines).toHaveLength(3)
  expect(lines[1]).toContain('"2026-12-29T08:30:00.125001Z","s","1"')
  expect(lines[1]).toContain('"Hot, ""very"""')
  // A spreadsheet must not run a message as a formula.
  expect(lines[2]).toContain(`"'=1+1"`)
})

it('shows milliseconds', () => {
  expect(eventTime('2026-12-29T08:30:00.125001Z')).toMatch(/\.125$/)
  expect(eventTime('nonsense')).toBe('nonsense')
})
