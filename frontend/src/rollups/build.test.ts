import { describe, expect, it } from 'vitest'
import { buildTask } from './build.ts'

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
