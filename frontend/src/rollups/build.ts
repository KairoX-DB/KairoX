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

/** A roll-up task from the Rollups page form. */
export function buildTask(f: {
  name: string
  intervalValue: number
  intervalUnit: Unit
  metric: string
  saveAs: string
  aggregator: string
  groupTags: string
}): RollupTask {
  const tags = f.groupTags
    .split(',')
    .map((t) => t.trim())
    .filter(Boolean)
  const sampling = { value: f.intervalValue, unit: f.intervalUnit }
  return {
    name: f.name.trim(),
    execution_interval: sampling,
    rollups: [
      {
        save_as: f.saveAs.trim(),
        query: {
          // First run: roll up the last day (or the last interval, if longer).
          start_relative:
            f.intervalUnit === 'minutes' || f.intervalUnit === 'hours' ? { value: 1, unit: 'days' } : sampling,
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
