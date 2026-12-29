import { describe, expect, it } from 'vitest'
import { buildTask as build, startOf, withLate } from './build.ts'

const buildTask = (f: Omit<Parameters<typeof build>[0], 'startFrom' | 'timeZone' | 'recalculateLate'>) =>
  build({ ...f, startFrom: 'recent', timeZone: '', recalculateLate: false })

describe('buildTask', () => {
  it('builds a KairosDB roll-up task', () => {
    const t = buildTask({
      name: ' hourly ',
      intervalValue: 1,
      intervalUnit: 'hours',
      metric: 'cpu',
      saveAs: 'cpu.1h',
      aggregator: 'avg',
      groupTags: 'host, ,site',
    })
    expect(t.name).toBe('hourly')
    expect(t.execution_interval).toEqual({ value: 1, unit: 'hours' })
    expect(t.rollups[0].save_as).toBe('cpu.1h')
    expect(t.rollups[0].query.start_relative).toEqual({
      value: 1,
      unit: 'days',
    })
    expect(t.rollups[0].query.metrics[0]).toEqual({
      name: 'cpu',
      group_by: [{ name: 'tag', tags: ['host', 'site'] }],
      aggregators: [{ name: 'avg', sampling: { value: 1, unit: 'hours' } }],
    })
  })

  it('gives a percentile its value', () => {
    const t = buildTask({
      name: 'p',
      intervalValue: 1,
      intervalUnit: 'hours',
      metric: 'm',
      saveAs: 'm.p95',
      aggregator: 'percentile',
      groupTags: '',
    })
    expect(t.rollups[0].query.metrics[0].aggregators).toEqual([
      { name: 'percentile', sampling: { value: 1, unit: 'hours' }, percentile: 0.95 },
    ])
  })

  it('follows twa with last, which the server needs', () => {
    const sampling = { value: 1, unit: 'hours' as const }
    const of = (aggregator: string) =>
      buildTask({ name: 't', intervalValue: 1, intervalUnit: 'hours', metric: 'm', saveAs: 'm.twa', aggregator, groupTags: '' })
        .rollups[0].query.metrics[0].aggregators
    expect(of('twa')).toEqual([{ name: 'twa', sampling }, { name: 'last', sampling }])
    expect(of('twa_step')).toEqual([{ name: 'twa', sampling, interpolation: 'step' }, { name: 'last', sampling }])
  })

  it('leaves out group_by without tags', () => {
    const t = buildTask({
      name: 'd',
      intervalValue: 1,
      intervalUnit: 'days',
      metric: 'm',
      saveAs: 'm.1d',
      aggregator: 'sum',
      groupTags: '',
    })
    expect(t.rollups[0].query.metrics[0].group_by).toBeUndefined()
    expect(t.rollups[0].query.start_relative).toEqual({
      value: 1,
      unit: 'days',
    })
  })
})

describe('start, time zone and late values', () => {
  const form = {
    name: 'd',
    intervalValue: 1,
    intervalUnit: 'days' as const,
    metric: 'm',
    saveAs: 'm.1d',
    aggregator: 'sum',
    groupTags: '',
    startFrom: 'recent' as const,
    timeZone: '',
    recalculateLate: false,
  }

  it('leaves out what is not chosen', () => {
    const t = build(form)
    expect(t).not.toHaveProperty('recalculate_late')
    expect(t.rollups[0].query).not.toHaveProperty('time_zone')
    expect(t.rollups[0].query.start_relative).toEqual({ value: 1, unit: 'days' })
  })

  it('adds what is chosen', () => {
    const t = build({ ...form, startFrom: 'all', timeZone: 'Asia/Kolkata', recalculateLate: true })
    expect(t.recalculate_late).toBe(true)
    expect(t.rollups[0].query.time_zone).toBe('Asia/Kolkata')
    expect(t.rollups[0].query.start_absolute).toBe(0)
    expect(startOf('year', t.execution_interval)).toEqual({ start_relative: { value: 1, unit: 'years' } })
  })

  it('turns late values on, with or without another start, and off', () => {
    const t = { ...build(form), id: 'x' }
    const on = withLate(t, true)
    expect(on).toEqual({ ...build(form), recalculate_late: true })
    const all = withLate(t, true, 'all').rollups[0].query
    expect(all.start_absolute).toBe(0)
    expect(all).not.toHaveProperty('start_relative')
    expect(withLate(on, false)).toEqual({ ...build(form), recalculate_late: false })
  })
})
