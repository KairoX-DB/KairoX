import type { Aggregator, RollupTask } from '../api/client.ts'

export type Unit = RollupTask['execution_interval']['unit']

/** The aggregators of a roll-up; `twa_step` is the form's name for twa with steps. */
function aggregators(name: string, sampling: Aggregator['sampling']): Aggregator[] {
  if (name === 'twa' || name === 'twa_step') {
    // The server wants an ordinary aggregator in every roll-up: `last` passes twa's one value per slot on.
    return [
      { name: 'twa', sampling, ...(name === 'twa_step' && { interpolation: 'step' as const }) },
      { name: 'last', sampling },
    ]
  }
  // The server refuses a percentile without its value; the task's JSON can change it.
  return [{ name, sampling, ...(name === 'percentile' && { percentile: 0.95 }) }]
}

/** Where a roll-up starts: `recent` is the last day, or the last interval if that is longer. */
export type StartFrom = 'recent' | 'month' | 'year' | 'all'

/** The start of a roll-up's query. */
export function startOf(
  from: StartFrom,
  interval: RollupTask['execution_interval'],
): Pick<RollupTask['rollups'][number]['query'], 'start_relative' | 'start_absolute'> {
  if (from === 'all') return { start_absolute: 0 }
  if (from === 'month') return { start_relative: { value: 1, unit: 'months' } }
  if (from === 'year') return { start_relative: { value: 1, unit: 'years' } }
  const short = !['days', 'weeks', 'months', 'years'].includes(interval.unit)
  return { start_relative: short ? { value: 1, unit: 'days' } : interval }
}

/** The task with "recalculate late values" on or off, and on, optionally with another start. */
export function withLate(t: RollupTask, on: boolean, from?: StartFrom): RollupTask {
  const { id: _id, ...task } = t
  if (!on) return { ...task, recalculate_late: false }
  return {
    ...task,
    recalculate_late: true,
    rollups: task.rollups.map((r) => {
      if (!from) return r
      const { start_relative: _r, start_absolute: _a, ...query } = r.query
      return { ...r, query: { ...startOf(from, task.execution_interval), ...query } }
    }),
  }
}

/** A roll-up task from the Rollups page form. */
export function buildTask(f: {
  name: string
  intervalValue: number
  intervalUnit: Unit
  metric: string
  saveAs: string
  aggregator: string
  groupTags: string
  startFrom: StartFrom
  /** Empty: UTC. */
  timeZone: string
  recalculateLate: boolean
}): RollupTask {
  const tags = f.groupTags
    .split(',')
    .map((t) => t.trim())
    .filter(Boolean)
  const sampling = { value: f.intervalValue, unit: f.intervalUnit }
  return {
    name: f.name.trim(),
    execution_interval: sampling,
    ...(f.recalculateLate && { recalculate_late: true }),
    rollups: [
      {
        save_as: f.saveAs.trim(),
        query: {
          ...startOf(f.startFrom, sampling),
          ...(f.timeZone && { time_zone: f.timeZone }),
          metrics: [
            {
              name: f.metric.trim(),
              ...(tags.length ? { group_by: [{ name: 'tag', tags }] } : {}),
              aggregators: aggregators(f.aggregator, sampling),
            },
          ],
        },
      },
    ],
  }
}
