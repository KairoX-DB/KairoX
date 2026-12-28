import { describe, expect, it } from 'vitest'
import { csvCell } from './csv.ts'

describe('CSV cells', () => {
  it('quotes text', () => {
    expect(csvCell('user:bob')).toBe('"user:bob"')
    expect(csvCell('say "hi", bob')).toBe('"say ""hi"", bob"')
    expect(csvCell('2026-12-28T10:00:00.000Z')).toBe('"2026-12-28T10:00:00.000Z"')
    expect(csvCell('')).toBe('""')
  })
  it('never starts a formula', () => {
    expect(csvCell('=HYPERLINK("https://x.example")')).toBe('"\'=HYPERLINK(""https://x.example"")"')
    for (const v of ['+1', '-1', '@SUM(A1)', '\t=1', ' =1', '\r=1']) expect(csvCell(v)).toBe(`"'${v}"`)
  })
})
