import { describe, expect, it } from 'vitest'
import { formatTags, parseSeries, parseTags } from './tags.ts'

describe('tag conditions', () => {
  it('parses and formats', () => {
    expect(parseTags('')).toEqual({ tags: {} })
    expect(parseTags(' site = plant1|plant2 , line=a ').tags).toEqual({ site: ['plant1', 'plant2'], line: ['a'] })
    expect(formatTags({ site: ['plant1', 'plant2'], line: ['a'] })).toBe('site=plant1|plant2, line=a')
    expect(formatTags(undefined)).toBe('')
  })

  it('reports mistakes', () => {
    expect(parseTags('plant1').error).toMatch(/tag=value/)
    expect(parseTags('site=').error).toMatch(/at least one value/)
    expect(parseTags('site=a, site=b').error).toMatch(/twice/)
  })

  it('reads one series', () => {
    expect(parseSeries('site=plant1, line=a')).toEqual({ tags: { site: 'plant1', line: 'a' } })
    expect(parseSeries('site=a|b').error).toMatch(/one value per tag/)
  })
})
