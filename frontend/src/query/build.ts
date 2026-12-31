// Turns the explorer's form state into a KairosDB query, and query results
// into chart series. Pure functions, unit tested in build.test.ts.

import type {
  AcrossName,
  Aggregator,
  DataPoint,
  Grouper,
  PointValue,
  Quality,
  QueryRequest,
  QueryResult,
  RelativeTime,
} from '../api/client.ts'

export type Unit = RelativeTime['unit']
export const UNITS: Unit[] = ['milliseconds', 'seconds', 'minutes', 'hours', 'days', 'weeks', 'months', 'years']

/** The aggregators KairoX implements, with the extra field each one takes. */
export const AGGREGATORS = {
  avg: 'range',
  count: 'range',
  dev: 'range',
  first: 'range',
  last: 'range',
  least_squares: 'range',
  max: 'range',
  min: 'range',
  percentile: 'percentile',
  sum: 'range',
  twa: 'twa',
  diff: 'none',
  div: 'divisor',
  rate: 'unit',
  sampler: 'unit',
  scale: 'factor',
  gaps: 'range',
  sma: 'size',
} as const satisfies Record<string, 'range' | 'percentile' | 'divisor' | 'factor' | 'unit' | 'size' | 'twa' | 'none'>

export type AggName = keyof typeof AGGREGATORS
export type Align = 'none' | 'sampling' | 'start' | 'end'

export interface AggRow {
  name: AggName
  value: number
  unit: Unit
  align: Align
  /** percentile (0..1], divisor or factor, depending on the aggregator; twa: 1 for steps, 0 for straight lines. */
  param: number
}

export type Range =
  | { mode: 'relative'; value: number; unit: Unit }
  | { mode: 'absolute'; start: string; end: string } // datetime-local strings, local time

export type GroupType = 'tag' | 'time' | 'value'

/** One "Group by" row. Tag rows name a tag; time rows cut by time of the period; value rows by value range. */
export interface GroupRow {
  type: GroupType
  tag: string
  /** time: bucket length; value: range size. */
  value: number
  unit: Unit
  /** time: buckets per cycle, for example 24 one-hour buckets in a day. */
  count: number
}

/** One "Tags" row: keep only series whose tag `key` is one of `values`. */
export interface TagRow {
  key: string
  values: string[]
}

/** The ways to combine series, in the order the form and the results list them. */
export const ACROSS: { name: AcrossName; title: string }[] = [
  { name: 'avg', title: 'Average' },
  { name: 'min', title: 'Minimum' },
  { name: 'max', title: 'Maximum' },
  { name: 'sum', title: 'Sum' },
  { name: 'count', title: 'Count' },
]

export interface ExplorerState {
  metric: string
  range: Range
  tags: TagRow[]
  groups: GroupRow[]
  aggregators: AggRow[]
  /**
   * The across-series step. 'auto' follows the aggregators (see acrossOf) until the user chooses;
   * an empty list pools the readings of all series, as KairosDB does.
   */
  across: AcrossName[] | 'auto'
  timeZone: string
}

export const DEFAULT_STATE: ExplorerState = {
  metric: '',
  range: { mode: 'relative', value: 24, unit: 'hours' },
  tags: [],
  groups: [],
  aggregators: [],
  across: 'auto',
  timeZone: '',
}

/** The aggregator that gives each series its last time slots, or none: across-series needs one. */
function slotAggregator(rows: AggRow[]): AggName | undefined {
  const last = rows.findLast((a) => a.name !== 'gaps' && ['range', 'percentile', 'twa'].includes(AGGREGATORS[a.name]))
  // The two points of a trend line keep the times of each series' own readings.
  return last?.name === 'least_squares' ? undefined : last?.name
}

export const canCombine = (rows: AggRow[]): boolean => slotAggregator(rows) !== undefined

/** The across-series step in use: the user's choice, or the one that fits the aggregators. */
export function acrossOf(s: Pick<ExplorerState, 'aggregators' | 'across'>): AcrossName[] {
  const slot = slotAggregator(s.aggregators)
  if (!slot) return []
  if (s.across !== 'auto') return s.across
  // The lowest of the lows, the total of the totals.
  if (slot === 'min' || slot === 'max' || slot === 'sum') return [slot]
  if (slot === 'count') return ['sum']
  // First and last may be text, such as a state, which cannot be combined.
  if (slot === 'first' || slot === 'last') return []
  return ['avg']
}

export function newGroup(type: GroupType = 'tag'): GroupRow {
  return type === 'time'
    ? { type, tag: '', value: 1, unit: 'hours', count: 24 }
    : type === 'value'
      ? { type, tag: '', value: 100, unit: 'hours', count: 0 }
      : { type, tag: '', value: 1, unit: 'hours', count: 0 }
}

/** The tag filter as KairosDB wants it; rows with no key or no value are left out. */
export function tagFilter(rows: TagRow[]): Record<string, string[]> {
  const out: Record<string, string[]> = {}
  for (const r of rows) {
    const k = r.key.trim()
    if (!k || r.values.length === 0) continue
    out[k] = [...new Set([...(out[k] ?? []), ...r.values])]
  }
  return out
}

export function groupers(rows: GroupRow[]): Grouper[] {
  const out: Grouper[] = []
  const tags = [...new Set(rows.filter((g) => g.type === 'tag' && g.tag.trim()).map((g) => g.tag.trim()))]
  if (tags.length) out.push({ name: 'tag', tags })
  for (const g of rows) {
    if (g.type === 'time' && g.value > 0 && g.count > 0)
      out.push({ name: 'time', range_size: { value: g.value, unit: g.unit }, group_count: g.count })
    if (g.type === 'value' && g.value > 0) out.push({ name: 'value', range_size: g.value })
  }
  return out
}

export function newAggregator(name: AggName = 'avg'): AggRow {
  const param = name === 'percentile' ? 0.95 : name === 'div' ? 1 : name === 'scale' ? 1 : name === 'sma' ? 5 : 0
  return { name, value: 1, unit: 'minutes', align: 'sampling', param }
}

function aggregator(row: AggRow, timeZone: string): Aggregator {
  const kind = AGGREGATORS[row.name]
  const a: Aggregator = { name: row.name }
  if (kind === 'range' || kind === 'percentile') {
    a.sampling = { value: row.value, unit: row.unit }
    if (row.align === 'sampling') a.align_sampling = true
    if (row.align === 'start') a.align_start_time = true
    if (row.align === 'end') a.align_end_time = true
    if (timeZone) a.time_zone = timeZone
  }
  if (kind === 'twa') {
    // Its slots always start on whole units, so there is no alignment to choose.
    a.sampling = { value: row.value, unit: row.unit }
    if (row.param === 1) a.interpolation = 'step'
    if (timeZone) a.time_zone = timeZone
  }
  if (kind === 'percentile') a.percentile = row.param
  if (kind === 'divisor') a.divisor = row.param
  if (kind === 'factor') a.factor = row.param
  if (kind === 'size') a.size = row.param
  if (kind === 'unit') a.unit = row.unit
  return a
}

export function buildQuery(s: ExplorerState): QueryRequest {
  const tags = tagFilter(s.tags)
  const metric: QueryRequest['metrics'][number] = { name: s.metric.trim() }
  if (Object.keys(tags).length) metric.tags = tags
  const groups = groupers(s.groups)
  if (groups.length) metric.group_by = groups
  if (s.aggregators.length) metric.aggregators = s.aggregators.map((r) => aggregator(r, s.timeZone))
  const across = acrossOf(s)
  if (across.length) metric.across_series = { aggregators: across }
  // Raw values come with their quality; aggregates already leave out bad values.
  if (!s.aggregators.length) metric.include_quality = true
  const q: QueryRequest = { metrics: [metric] }
  if (s.range.mode === 'relative') {
    q.start_relative = { value: s.range.value, unit: s.range.unit }
  } else {
    q.start_absolute = new Date(s.range.start).getTime()
    if (s.range.end) q.end_absolute = new Date(s.range.end).getTime()
  }
  return q
}

/** How many series took part in the slots of an across-series answer, and whether one was missing in any slot. */
export function seriesTaking(results: QueryResult[]): { min: number; max: number; missing: boolean } | null {
  // Every aggregator of a group reports the same counts.
  const first = results[0]?.across_series?.aggregator
  const groups = results.flatMap((r) => (r.across_series?.aggregator === first && r.across_series ? [r.across_series] : []))
  let [min, max, missing] = [Infinity, 0, false]
  for (const g of groups) {
    for (const [, n] of g.series_count) {
      min = Math.min(min, n)
      max = Math.max(max, n)
      missing ||= n < g.series
    }
  }
  return max ? { min, max, missing } : null
}

/** Label of one result: its group_by tag values (and time or value group), else its single-valued tags. */
export function seriesLabel(r: QueryResult): string {
  const grouped = r.group_by?.find((g) => g.name === 'tag')?.tags ?? []
  const keys = grouped.length ? grouped : Object.keys(r.tags).filter((k) => r.tags[k].length === 1)
  const parts = keys.map((k) => `${k}=${(r.tags[k] ?? []).join('|')}`)
  for (const g of r.group_by ?? []) {
    if ((g.name === 'time' || g.name === 'value') && g.group) parts.push(`${g.name} group ${g.group.group_number}`)
  }
  const across = ACROSS.find((a) => a.name === r.across_series?.aggregator)
  const name = across ? `${r.name} ${across.title.toLowerCase()}` : r.name
  return parts.length ? `${name} {${parts.join(', ')}}` : name
}

/** What a result holds, when it is not numbers. A metric with several data types has one result per type. */
function kind(r: QueryResult): string {
  const v = (r.values as DataPoint[]).find(([, v]) => v !== null)?.[1]
  if (typeof v === 'string') return 'text'
  if (typeof v === 'boolean') return 'true/false'
  return Array.isArray(v) ? 'arrays' : ''
}

/** Per result, whether the chart draws it. Next to numbers, text and true/false have no place on the scale. */
export function drawn(results: QueryResult[]): boolean[] {
  const numbers = results.some((r) => r.values.length > 0 && kind(r) === '')
  return results.map((r) => (numbers ? kind(r) === '' : kind(r) !== 'arrays'))
}

/** Labels of all results; one that the chart leaves out says what it holds and where to see it. */
export function seriesLabels(results: QueryResult[]): string[] {
  const shown = drawn(results)
  return results.map((r, i) =>
    shown[i] || onlyArrays(results) ? seriesLabel(r) : `${seriesLabel(r)} (${kind(r)}, see Table)`,
  )
}

/** Whether every value found is an array: nothing a line can show. */
export const onlyArrays = (results: QueryResult[]): boolean => {
  const found = results.filter((r) => r.values.length)
  return found.length > 0 && found.every((r) => kind(r) === 'arrays')
}

/** An array for a table cell: its first numbers, and how many there are. */
export function arrayText(v: number[], first = 8): string {
  if (v.length <= first) return `[${v.join(', ')}]`
  return `[${v.slice(0, first).join(', ')}, …] ${v.length.toLocaleString()} numbers`
}

/**
 * Short names for a legend: only what tells the lines apart. Twenty lines
 * `aqms.pm10 {city=Pune}` become a `city` heading and the names `Pune`...
 * Falls back to the full labels when the short ones would not be unique.
 */
export function legendNames(results: QueryResult[]): { heading: string; names: string[] } {
  const full = { heading: 'Series', names: seriesLabels(results) }
  if (results.length < 2) return full
  const grouped = results[0].group_by?.find((g) => g.name === 'tag')?.tags ?? []
  const value = (r: QueryResult, k: string) => (r.tags[k] ?? []).join('|')
  const keys = grouped.filter((k) => results.some((r) => value(r, k) !== value(results[0], k)))
  const names = results.map((r) => {
    const parts = keys.map((k) => value(r, k) || `no ${k}`)
    for (const g of r.group_by ?? []) {
      if ((g.name === 'time' || g.name === 'value') && g.group) parts.push(`${g.name} group ${g.group.group_number}`)
    }
    const across = ACROSS.find((a) => a.name === r.across_series?.aggregator)
    if (across && results.some((o) => o.across_series?.aggregator !== r.across_series?.aggregator)) {
      parts.push(across.title.toLowerCase())
    }
    return parts.join(' · ')
  })
  if (names.some((n) => !n) || new Set(names).size !== names.length) return full
  return { heading: keys.join(' · ') || 'Series', names }
}

/** A duration for people: 420 ms, 7.19 s, 1 min 5 s. */
export function duration(ms: number): string {
  if (ms < 1) return 'under 1 ms'
  if (ms < 999.5) return `${Math.round(ms)} ms`
  if (ms < 59_950) return `${+(ms / 1000).toFixed(ms < 9_995 ? 2 : 1)} s`
  const s = Math.round(ms / 1000)
  return `${Math.floor(s / 60)} min ${s % 60} s`
}

/** A short label for a range, such as "Last 24 hours". */
export function rangeLabel(r: Range): string {
  if (r.mode === 'relative') return `Last ${r.value} ${r.value === 1 ? r.unit.replace(/s$/, '') : r.unit}`
  const f = (v: string) => (v ? new Date(v).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' }) : 'now')
  return `${f(r.start)} → ${f(r.end)}`
}

/**
 * uPlot's aligned format: shared x (seconds), one y array per result.
 * Booleans plot as 0 and 1; text values (states) as 0, 1, 2... in the
 * order each state first appears, so state changes show as steps. What
 * [`drawn`] leaves out has no values here.
 *
 * Raw values carry a quality: one of bad quality is a gap (`null`), which
 * breaks the line, while a time only another line has is `undefined`, which
 * does not. After aggregators such a time is a gap too: a bucket without data.
 */
export function alignSeries(results: QueryResult[]): [number[], ...(number | null | undefined)[][]] {
  const xs = [...new Set(results.flatMap((r) => r.values.map(([t]) => t)))].sort((a, b) => a - b)
  const index = new Map(xs.map((t, i) => [t, i]))
  const shown = drawn(results)
  const ys = results.map((r, i) => {
    if (!shown[i]) return new Array<number | null | undefined>(xs.length).fill(null)
    const readings = (r.values as DataPoint[]).some(([, , q]) => q !== undefined)
    const y = new Array<number | null | undefined>(xs.length).fill(readings ? undefined : null)
    const states = new Map<string, number>()
    for (const [t, v, q] of r.values as DataPoint[]) {
      if (q === 'bad' || Array.isArray(v)) {
        y[index.get(t)!] = null
        continue
      }
      let n: number | null
      if (typeof v === 'boolean') n = v ? 1 : 0
      else if (typeof v === 'string') {
        if (!states.has(v)) states.set(v, states.size)
        n = states.get(v)!
      } else n = v
      y[index.get(t)!] = n
    }
    return y
  })
  return [xs.map((t) => t / 1000), ...ys]
}

/** Per result, the values as returned (text and booleans included), by timestamp (ms). */
export function rawValues(results: QueryResult[]): Map<number, PointValue>[] {
  return results.map((r) => new Map((r.values as DataPoint[]).map(([t, v]) => [t, v])))
}

/** Per result, the timestamps (ms) of values whose quality is not good. */
export function qualityFlags(results: QueryResult[]): Map<number, Quality>[] {
  return results.map(
    (r) =>
      new Map(
        (r.values as DataPoint[])
          .filter(([, , q]) => q !== undefined && q !== 'good')
          .map(([t, , q]) => [t, q as Quality]),
      ),
  )
}

/** State <-> URL, so a query can be bookmarked and shared. */
export function encodeState(s: ExplorerState): string {
  return JSON.stringify(s)
}

export function decodeState(text: string | null): ExplorerState {
  if (!text) return DEFAULT_STATE
  try {
    const v = JSON.parse(text) as Partial<ExplorerState> & { tags?: unknown; groupBy?: string[] }
    // Links from before the redesign kept tags as an object and group_by as a list of tag names.
    const tags: TagRow[] = Array.isArray(v.tags)
      ? (v.tags as TagRow[])
      : Object.entries((v.tags as Record<string, string[]> | undefined) ?? {}).map(([key, values]) => ({ key, values }))
    const groups: GroupRow[] = v.groups ?? (v.groupBy ?? []).map((tag) => ({ ...newGroup('tag'), tag }))
    return {
      metric: v.metric ?? '',
      range: v.range ?? DEFAULT_STATE.range,
      timeZone: v.timeZone ?? '',
      tags,
      groups,
      aggregators: (v.aggregators ?? []).filter((a) => a.name in AGGREGATORS),
      // Links from before across-series keep pooling the readings, so they show the same chart.
      across: v.across ?? [],
    }
  } catch {
    return DEFAULT_STATE
  }
}
