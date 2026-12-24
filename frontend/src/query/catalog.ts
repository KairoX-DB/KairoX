// The aggregator popup's list: KairoX's aggregators, grouped and described in plain words.

import type { AcrossName } from '../api/client.ts'
import type { AggName, AggRow } from './build.ts'
import { ACROSS, AGGREGATORS } from './build.ts'

export interface CatalogItem {
  name: AggName
  title: string
  group: 'Basic' | 'Statistics' | 'Change' | 'Transform'
  desc: string
}

export const CATALOG: CatalogItem[] = [
  { group: 'Basic', name: 'avg', title: 'Average', desc: 'Mean of the readings in each time slot' },
  {
    group: 'Basic',
    name: 'twa',
    title: 'Time-weighted average',
    desc: 'Counts each value for as long as it lasted: the right average for compressed metrics',
  },
  { group: 'Basic', name: 'sum', title: 'Sum', desc: 'Adds up the readings in each slot' },
  { group: 'Basic', name: 'min', title: 'Minimum', desc: 'Lowest reading in each slot' },
  { group: 'Basic', name: 'max', title: 'Maximum', desc: 'Highest reading in each slot' },
  { group: 'Basic', name: 'count', title: 'Count', desc: 'How many readings arrived in each slot' },
  { group: 'Basic', name: 'first', title: 'First', desc: 'First reading in each slot' },
  { group: 'Basic', name: 'last', title: 'Last', desc: 'Latest reading in each slot' },
  { group: 'Statistics', name: 'percentile', title: 'Percentile', desc: 'For example the 95th percentile in each slot' },
  { group: 'Statistics', name: 'dev', title: 'Standard deviation', desc: 'How widely readings spread in each slot' },
  { group: 'Statistics', name: 'least_squares', title: 'Trend line', desc: 'Straight-line fit through each slot' },
  { group: 'Change', name: 'rate', title: 'Rate of change', desc: 'Change per time unit, such as kWh per hour' },
  { group: 'Change', name: 'diff', title: 'Difference', desc: 'Change from one reading to the next' },
  { group: 'Change', name: 'sampler', title: 'Per time unit', desc: 'Value scaled to one time unit' },
  { group: 'Transform', name: 'scale', title: 'Scale', desc: 'Multiply every value by a factor' },
  { group: 'Transform', name: 'div', title: 'Divide', desc: 'Divide every value by a number' },
  { group: 'Transform', name: 'sma', title: 'Moving average', desc: 'Average of the last N readings' },
  { group: 'Transform', name: 'gaps', title: 'Mark gaps', desc: 'Show empty slots as gaps instead of joining the line' },
]

export const BY_NAME = Object.fromEntries(CATALOG.map((c) => [c.name, c])) as Record<AggName, CatalogItem>

const unitWord = (n: number, u: string) => (n === 1 ? u.replace(/s$/, '') : u)

/** "every 5 minutes", "95th percentile, every 1 hour", "× 2"… */
export function aggDetail(a: AggRow): string {
  const kind = AGGREGATORS[a.name]
  const every = `every ${a.value} ${unitWord(a.value, a.unit)}`
  if (kind === 'range') return every
  if (kind === 'twa') return a.param === 1 ? `${every}, as steps` : every
  if (kind === 'percentile') return `${+(a.param * 100).toFixed(2)}th percentile, ${every}`
  if (kind === 'unit') return `per ${unitWord(1, a.unit)}`
  if (kind === 'factor') return `× ${a.param}`
  if (kind === 'divisor') return `÷ ${a.param}`
  if (kind === 'size') return `last ${a.param} readings`
  return 'no settings'
}

/** The whole chain in one line, for the result header. */
export function aggChain(rows: AggRow[], across: AcrossName[] = []): string {
  if (!rows.length) return 'raw points'
  const chain = rows
    .map((a) => {
      const d = aggDetail(a)
      return `${BY_NAME[a.name].title.toLowerCase()}${d === 'no settings' ? '' : ` ${d}`}`
    })
    .join(' → ')
  if (!across.length) return chain
  const names = ACROSS.filter((a) => across.includes(a.name)).map((a) => a.title.toLowerCase())
  return `${chain} per series → ${names.join(', ')} across series`
}
