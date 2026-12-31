import type { DataPoint, QueryResult } from '../api/client.ts'
import { describe, expect, it } from 'vitest'
import {
  acrossOf,
  alignSeries,
  buildQuery,
  DEFAULT_STATE,
  decodeState,
  duration,
  encodeState,
  legendNames,
  newAggregator,
  newGroup,
  qualityFlags,
  seriesLabel,
  seriesLabels,
  onlyArrays,
  arrayText,
  seriesTaking,
} from './build.ts'

describe('buildQuery', () => {
  it('builds a relative raw query', () => {
    expect(buildQuery({ ...DEFAULT_STATE, metric: ' cpu ' })).toEqual({
      start_relative: { value: 24, unit: 'hours' },
      metrics: [{ name: 'cpu', include_quality: true }],
    })
  })

  it('flags values whose quality is not good', () => {
    const flags = qualityFlags([
      { name: 'm', tags: {}, values: [[1000, 1, 'good'], [2000, 2, 'bad'], [3000, 3, 'uncertain'], [4000, 4]] },
    ])
    expect([...flags[0]]).toEqual([
      [2000, 'bad'],
      [3000, 'uncertain'],
    ])
  })

  it('adds tags, group_by and an aggregator chain', () => {
    const q = buildQuery({
      ...DEFAULT_STATE,
      metric: 'cpu',
      tags: [
        { key: 'host', values: ['a'] },
        { key: 'host', values: ['b', 'a'] },
        { key: 'dc', values: [] },
      ],
      groups: [
        { ...newGroup('tag'), tag: 'host' },
        { ...newGroup('time'), value: 1, unit: 'hours', count: 24 },
        { ...newGroup('value'), value: 50 },
        { ...newGroup('tag'), tag: ' ' },
      ],
      timeZone: 'Asia/Kolkata',
      across: ['min', 'sum'],
      aggregators: [
        { ...newAggregator('percentile'), value: 5, align: 'start' },
        { ...newAggregator('rate'), unit: 'seconds' },
        { ...newAggregator('scale'), param: 2 },
      ],
    })
    expect(q.metrics[0]).toEqual({
      name: 'cpu',
      tags: { host: ['a', 'b'] },
      group_by: [
        { name: 'tag', tags: ['host'] },
        { name: 'time', range_size: { value: 1, unit: 'hours' }, group_count: 24 },
        { name: 'value', range_size: 50 },
      ],
      aggregators: [
        {
          name: 'percentile',
          sampling: { value: 5, unit: 'minutes' },
          align_start_time: true,
          time_zone: 'Asia/Kolkata',
          percentile: 0.95,
        },
        { name: 'rate', unit: 'seconds' },
        { name: 'scale', factor: 2 },
      ],
      across_series: { aggregators: ['min', 'sum'] },
    })
  })

  it('suggests an across-series step until one is chosen', () => {
    const of = (names: Parameters<typeof newAggregator>[0][], across: 'auto' | 'max'[] = 'auto') =>
      acrossOf({ aggregators: names.map((n) => newAggregator(n)), across })
    expect(of(['avg'])).toEqual(['avg'])
    expect(of(['avg', 'max', 'scale', 'gaps'])).toEqual(['max'])
    expect(of(['count'])).toEqual(['sum'])
    expect(of(['last'])).toEqual([]) // may be text
    expect(of(['avg'], ['max'])).toEqual(['max'])
    expect(of(['avg'], [])).toEqual([])
    // Without shared time slots the server refuses the step, so it is never sent.
    for (const names of [[], ['rate'], ['gaps'], ['least_squares']] as const) expect(of([...names], ['max'])).toEqual([])
  })

  it('gives twa its slot, and steps when chosen', () => {
    const of = (param: number) =>
      buildQuery({ ...DEFAULT_STATE, metric: 'm', aggregators: [{ ...newAggregator('twa'), unit: 'hours', param }] })
        .metrics[0].aggregators
    expect(of(0)).toEqual([{ name: 'twa', sampling: { value: 1, unit: 'hours' } }])
    expect(of(1)).toEqual([{ name: 'twa', sampling: { value: 1, unit: 'hours' }, interpolation: 'step' }])
  })

  it('converts absolute local times to epoch ms', () => {
    const q = buildQuery({ ...DEFAULT_STATE, metric: 'm', range: { mode: 'absolute', start: '2026-01-02T03:04', end: '' } })
    expect(q.start_absolute).toBe(new Date('2026-01-02T03:04').getTime())
    expect(q.end_absolute).toBeUndefined()
  })
})

describe('results', () => {
  it('labels by group_by tags', () => {
    const r = { name: 'cpu', tags: { host: ['a'], dc: ['x', 'y'] }, group_by: [{ name: 'tag', tags: ['host'] }], values: [] }
    expect(seriesLabel(r)).toBe('cpu {host=a}')
    expect(seriesLabel({ name: 'cpu', tags: { dc: ['x', 'y'] }, values: [] })).toBe('cpu')
  })

  it('tells the types of one metric apart', () => {
    const r = (values: DataPoint[]): QueryResult => ({ name: 'm', tags: { host: ['a'] }, values })
    const mixed = [r([[1, 10]]), r([[2, 'ERROR']]), r([[3, [1, 2]]])]
    expect(seriesLabels(mixed)).toEqual([
      'm {host=a}',
      'm {host=a} (text, see Table)',
      'm {host=a} (arrays, see Table)',
    ])
    expect(legendNames(mixed).names).toEqual(seriesLabels(mixed))
    expect(seriesLabels([mixed[1]])).toEqual(['m {host=a}'])
    expect(alignSeries(mixed).slice(1)).toEqual([[10, null, null], [null, null, null], [null, null, null]])
    expect(alignSeries([mixed[1]])[1]).toEqual([0])
    expect([onlyArrays(mixed), onlyArrays([mixed[2]]), onlyArrays([])]).toEqual([false, true, false])
    expect(arrayText([1, 2.5])).toBe('[1, 2.5]')
    expect(arrayText([1, 2, 3], 2)).toBe('[1, 2, …] 3 numbers')
  })

  it('names legend lines by what differs', () => {
    const r = (tags: Record<string, string>, keys: string[], name = 'aqms.pm10'): QueryResult => ({
      name,
      tags: Object.fromEntries(Object.entries(tags).map(([k, v]) => [k, [v]])),
      group_by: [{ name: 'tag', tags: keys }],
      values: [],
    })
    expect(legendNames([r({ city: 'Pune' }, ['city']), r({ city: 'Surat' }, ['city'])])).toEqual({
      heading: 'city',
      names: ['Pune', 'Surat'],
    })
    // The same state everywhere says nothing; two tags that differ are both shown.
    const keys = ['state', 'city', 'station']
    expect(
      legendNames([
        r({ state: 'MH', city: 'Pune', station: '1' }, keys),
        r({ state: 'MH', city: 'Pune', station: '2' }, keys),
        r({ state: 'MH', city: 'Mumbai', station: '1' }, keys),
      ]),
    ).toEqual({ heading: 'city · station', names: ['Pune · 1', 'Pune · 2', 'Mumbai · 1'] })
    // One line, or lines the short names cannot tell apart, keep the full label.
    expect(legendNames([r({ city: 'Pune' }, ['city'])]).names).toEqual(['aqms.pm10 {city=Pune}'])
    expect(legendNames([r({}, []), r({}, [], 'other')]).names).toEqual(['aqms.pm10', 'other'])
  })

  it('writes durations for people', () => {
    expect([0.2, 412.7, 7190, 12_340, 65_000].map(duration)).toEqual([
      'under 1 ms',
      '413 ms',
      '7.19 s',
      '12.3 s',
      '1 min 5 s',
    ])
  })

  it('labels combined series and counts who took part', () => {
    const r = (aggregator: 'min' | 'max', area: string, series: number, series_count: [number, number][]): QueryResult => ({
      name: 'tank.level',
      tags: { area: [area], tank: ['a', 'b'] },
      group_by: [{ name: 'tag', tags: ['area'] }],
      across_series: { aggregator, series, series_count },
      values: [],
    })
    const results = [
      r('min', 'north', 3, [[0, 3], [1, 2]]),
      r('max', 'north', 3, [[0, 3], [1, 2]]),
      r('min', 'south', 1, [[0, 1]]),
    ]
    expect(seriesLabel(results[1])).toBe('tank.level maximum {area=north}')
    expect(seriesTaking(results)).toEqual({ min: 1, max: 3, missing: true })
    expect(seriesTaking([results[2]])).toEqual({ min: 1, max: 1, missing: false })
    expect(seriesTaking([{ name: 'cpu', tags: {}, values: [] }])).toBeNull()
  })

  it('aligns series on a shared x axis in seconds', () => {
    const a = { name: 'a', tags: {}, values: [[1000, 1], [3000, 3]] as [number, number][] }
    const b = { name: 'b', tags: {}, values: [[2000, 2], [3000, 4]] as [number, number][] }
    expect(alignSeries([a, b])).toEqual([[1, 2, 3], [1, null, 3], [null, 2, 4]])
  })

  it('breaks a line of raw values at bad quality only', () => {
    const a = { name: 'a', tags: {}, values: [[1000, 1, 'good'], [3000, 1, 'bad'], [5000, 2, 'uncertain']] }
    const b = { name: 'b', tags: {}, values: [[2000, 7, 'good'], [5000, 8, 'good']] }
    expect(alignSeries([a, b] as QueryResult[])).toEqual([
      [1, 2, 3, 5],
      [1, undefined, null, 2],
      [undefined, 7, undefined, 8],
    ])
  })

  it('plots booleans as 0/1 and states as steps', () => {
    const r = {
      name: 's',
      tags: {},
      values: [
        [1000, 'RUN'],
        [2000, 'STOP'],
        [3000, 'RUN'],
      ],
    } as QueryResult
    const b2 = { name: 'b', tags: {}, values: [[1000, true], [2000, false]] } as QueryResult
    expect(alignSeries([r, b2])).toEqual([[1, 2, 3], [0, 1, 0], [1, 0, null]])
  })

  it('round-trips state through the URL and ignores junk', () => {
    const s = { ...DEFAULT_STATE, metric: 'm', aggregators: [newAggregator('sum')] }
    expect(decodeState(encodeState(s))).toEqual(s)
    expect(decodeState('{bad')).toEqual(DEFAULT_STATE)
    expect(decodeState(null)).toEqual(DEFAULT_STATE)
  })

  it('reads links from before the redesign', () => {
    const old = JSON.stringify({ metric: 'm', tags: { site: ['a'] }, groupBy: ['site'], aggregators: [], timeZone: '' })
    const s = decodeState(old)
    expect(s.tags).toEqual([{ key: 'site', values: ['a'] }])
    expect(s.groups).toEqual([{ ...newGroup('tag'), tag: 'site' }])
    expect(s.across).toEqual([]) // the same chart as when the link was made
  })
})
