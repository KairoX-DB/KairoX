import {
  IconBolt,
  IconCalendar,
  IconCheck,
  IconChevronDown,
  IconChevronUp,
  IconLayoutSidebarLeftCollapse,
  IconLayoutSidebarLeftExpand,
  IconPlayerPlayFilled,
  IconPlus,
  IconSearch,
  IconX,
  IconNote,
} from '@tabler/icons-react'
import { useMutation, useQuery } from '@tanstack/react-query'
import { type ReactNode, useEffect, useMemo, useRef, useState } from 'react'
import { Alert, Button, Form, Modal } from 'react-bootstrap'
import { Link, useSearchParams } from 'react-router'
import { type AcrossName, api, type EventRecord, type PointValue } from '../api/client.ts'
import { Combobox, MultiCombobox } from '../components/Combobox.tsx'
import { Help, HelpLabel } from '../components/Help.tsx'
import TimeChart, { type Mark, type SeriesStyle } from '../components/TimeChart.tsx'
import { EventDetails } from '../events/EventDetails.tsx'
import { eventTime, eventTitle } from '../events/format.ts'
import {
  ACROSS,
  acrossOf,
  AGGREGATORS,
  type AggRow,
  alignSeries,
  buildQuery,
  canCombine,
  decodeState,
  duration,
  encodeState,
  type ExplorerState,
  type GroupRow,
  type GroupType,
  newAggregator,
  newGroup,
  qualityFlags,
  legendNames,
  onlyArrays,
  drawn as drawnResults,
  arrayText,
  rawValues,
  type Range,
  rangeLabel,
  seriesLabels,
  seriesTaking,
  type TagRow,
  type Unit,
  UNITS,
} from '../query/build.ts'
import { allTimeZones } from '../query/timeZones.ts'
import type { HelpTopic } from '../help/topics.tsx'
import { aggChain, aggDetail, BY_NAME, CATALOG } from '../query/catalog.ts'

/** How twa joins two readings: AggRow.param. */
const TWA_BETWEEN = [
  { param: 0, label: 'Straight line' },
  { param: 1, label: 'Steps' },
]

const PRESETS: { value: number; unit: Unit }[] = [
  { value: 15, unit: 'minutes' },
  { value: 1, unit: 'hours' },
  { value: 6, unit: 'hours' },
  { value: 24, unit: 'hours' },
  { value: 7, unit: 'days' },
  { value: 30, unit: 'days' },
  { value: 90, unit: 'days' },
]
const PICK_UNITS: Unit[] = ['seconds', 'minutes', 'hours', 'days', 'weeks', 'months']
const ALIGN: { value: AggRow['align']; label: string }[] = [
  { value: 'sampling', label: 'Aligned' },
  { value: 'start', label: 'Slot start' },
  { value: 'end', label: 'Slot end' },
  { value: 'none', label: 'First point' },
]
const localInput = (d: Date) => new Date(d.getTime() - d.getTimezoneOffset() * 60000).toISOString().slice(0, 16)
const num = (v: number) =>
  Math.abs(v) >= 1e6 ? `${(v / 1e6).toFixed(2)}M` : Math.abs(v) >= 1e4 ? `${(v / 1e3).toFixed(1)}k` : `${+v.toFixed(2)}`
const cap = (u: string) => u[0].toUpperCase() + u.slice(1)

function useOutside(ref: React.RefObject<HTMLElement | null>, on: boolean, close: () => void) {
  useEffect(() => {
    if (!on) return
    const h = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) close()
    }
    const k = (e: KeyboardEvent) => e.key === 'Escape' && close()
    document.addEventListener('mousedown', h)
    document.addEventListener('keydown', k)
    return () => {
      document.removeEventListener('mousedown', h)
      document.removeEventListener('keydown', k)
    }
  }, [ref, on, close])
}

function Section({
  title,
  count,
  hint,
  help,
  onAdd,
  addLabel,
  children,
}: {
  title: string
  count?: number
  hint?: string
  help?: HelpTopic
  onAdd?: () => void
  addLabel?: string
  children: ReactNode
}) {
  return (
    <div className="kx-q-section">
      <div className="kx-q-head">
        <span className="kx-q-label">{title}</span>
        {help && <Help topic={help} />}
        {count !== undefined && <span className="kx-badge">{count}</span>}
        {hint && <span className="kx-q-hint">{hint}</span>}
        <span className="flex-fill" />
        {onAdd && (
          <button type="button" className="kx-add" onClick={onAdd} aria-label={addLabel} title={addLabel}>
            <IconPlus size={15} stroke={2.6} />
          </button>
        )}
      </div>
      {children}
    </div>
  )
}

function RemoveBtn({ onClick, label }: { onClick: () => void; label: string }) {
  return (
    <button type="button" className="kx-row-btn" onClick={onClick} aria-label={label} title={label}>
      <IconX size={13} stroke={2.6} />
    </button>
  )
}

function TimeRange({ range, onChange }: { range: Range; onChange: (r: Range) => void }) {
  const [open, setOpen] = useState(false)
  const [from, setFrom] = useState(() =>
    range.mode === 'absolute' ? range.start : localInput(new Date(Date.now() - 86_400_000)),
  )
  const [to, setTo] = useState(() => (range.mode === 'absolute' ? range.end : localInput(new Date())))
  const box = useRef<HTMLDivElement>(null)
  useOutside(box, open, () => setOpen(false))
  const on = (p: (typeof PRESETS)[number]) => range.mode === 'relative' && range.value === p.value && range.unit === p.unit
  return (
    <div className="kx-q-section position-relative" style={{ zIndex: 4 }} ref={box}>
      <span className="kx-q-label" id="kx-range-l">
        Time range
      </span>
      <button
        type="button"
        className={`kx-field kx-range-btn${open ? ' focus' : ''}`}
        aria-labelledby="kx-range-l"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <IconCalendar size={17} />
        <span className="flex-fill text-truncate text-start">{rangeLabel(range)}</span>
        <IconChevronDown size={16} />
      </button>
      {open && (
        <div className="kx-pop" role="listbox" aria-label="Time range">
          {PRESETS.map((p) => (
            <button
              key={`${p.value}${p.unit}`}
              type="button"
              role="option"
              aria-selected={on(p)}
              className={`kx-pop-item${on(p) ? ' on' : ''}`}
              onClick={() => {
                onChange({ mode: 'relative', ...p })
                setOpen(false)
              }}
            >
              <span className="flex-fill">{rangeLabel({ mode: 'relative', ...p })}</span>
              {on(p) && <IconCheck size={16} stroke={2.6} color="#FF5C8A" />}
            </button>
          ))}
          <div className="kx-pop-sep" />
          <div className="d-flex flex-column gap-2 px-2 pb-2 pt-1">
            <span className="kx-q-hint fw-bold">CUSTOM RANGE</span>
            <div className="d-flex flex-wrap gap-2 align-items-end">
              <label className="kx-mini-label">
                From
                <input type="datetime-local" className="form-control" value={from} onChange={(e) => setFrom(e.target.value)} />
              </label>
              <label className="kx-mini-label">
                To
                <input type="datetime-local" className="form-control" value={to} onChange={(e) => setTo(e.target.value)} />
              </label>
              <button
                type="button"
                className="kx-primary kx-small-btn"
                disabled={!from}
                onClick={() => {
                  onChange({ mode: 'absolute', start: from, end: to })
                  setOpen(false)
                }}
              >
                Apply
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}

function GroupRowEditor({
  row,
  tagKeys,
  onChange,
  onRemove,
}: {
  row: GroupRow
  tagKeys: string[]
  onChange: (r: GroupRow) => void
  onRemove: () => void
}) {
  const types: { t: GroupType; label: string }[] = [
    { t: 'tag', label: 'Tags' },
    { t: 'time', label: 'Time' },
    { t: 'value', label: 'Value' },
  ]
  return (
    <div className="kx-row">
      <div role="group" aria-label="Group by type" className="kx-seg">
        {types.map(({ t, label }) => (
          <button
            key={t}
            type="button"
            className={row.type === t ? 'on' : ''}
            onClick={() => t !== row.type && onChange({ ...newGroup(t), tag: row.tag })}
          >
            {label}
          </button>
        ))}
      </div>
      {row.type === 'tag' && (
        <div className="flex-fill min-w-0">
          <Combobox
            value={row.tag}
            options={tagKeys}
            free
            onChange={(tag) => onChange({ ...row, tag })}
            placeholder="tag name"
            ariaLabel="Group by tag"
          />
        </div>
      )}
      {row.type === 'time' && (
        <div className="d-flex gap-1 flex-fill min-w-0 align-items-center">
          <input
            type="number"
            min={1}
            className="form-control kx-num-in"
            value={row.value}
            onChange={(e) => onChange({ ...row, value: Number(e.target.value) })}
            aria-label="Time slot length"
            title="Slot length"
          />
          <div className="flex-fill min-w-0">
            <Combobox
              value={row.unit}
              options={UNITS}
              onChange={(u) => onChange({ ...row, unit: u as Unit })}
              ariaLabel="Time slot unit"
            />
          </div>
          <span className="kx-q-hint">×</span>
          <input
            type="number"
            min={1}
            className="form-control kx-num-in"
            value={row.count}
            onChange={(e) => onChange({ ...row, count: Number(e.target.value) })}
            aria-label="Slots per cycle"
            title="Slots per cycle, for example 24 hours in a day"
          />
        </div>
      )}
      {row.type === 'value' && (
        <div className="d-flex gap-2 flex-fill min-w-0 align-items-center">
          <span className="kx-q-hint text-nowrap">steps of</span>
          <input
            type="number"
            min={1}
            className="form-control"
            value={row.value}
            onChange={(e) => onChange({ ...row, value: Number(e.target.value) })}
            aria-label="Value range size"
          />
        </div>
      )}
      <RemoveBtn onClick={onRemove} label="Remove group by" />
    </div>
  )
}

function AggDialog({
  initial,
  adding,
  onSave,
  onClose,
}: {
  initial: AggRow
  adding: boolean
  onSave: (r: AggRow) => void
  onClose: () => void
}) {
  const [row, setRow] = useState(initial)
  const [q, setQ] = useState('')
  const box = useRef<HTMLDivElement>(null)
  useOutside(box, true, onClose)
  const kind = AGGREGATORS[row.name]
  const sel = BY_NAME[row.name]
  const ql = q.trim().toLowerCase()
  const items = CATALOG.filter((c) => !ql || `${c.title} ${c.name} ${c.desc} ${c.group}`.toLowerCase().includes(ql))
  const pick = (name: AggRow['name']) => ({ ...newAggregator(name), value: row.value, unit: row.unit, align: row.align })
  const unitPills = (value: Unit, set: (u: Unit) => void) => (
    <div role="group" aria-label="Unit" className="kx-seg wrap">
      {PICK_UNITS.map((u) => (
        <button key={u} type="button" className={value === u ? 'on' : ''} onClick={() => set(u)}>
          {cap(u)}
        </button>
      ))}
    </div>
  )
  const detail = aggDetail(row)
  return (
    <div className="kx-scrim">
      <div className="kx-dialog kx-glass" role="dialog" aria-modal="true" aria-labelledby="kx-agg-title" ref={box}>
        <div className="kx-dialog-head">
          <h2 id="kx-agg-title" className="m-0 me-auto" style={{ fontSize: 20, fontWeight: 700 }}>
            {adding ? 'Add an aggregator' : `Edit ${sel.title.toLowerCase()}`}
          </h2>
          <button
            type="button"
            className="kx-icon-btn"
            style={{ width: 40, height: 40 }}
            onClick={onClose}
            aria-label="Close"
          >
            <IconX size={16} />
          </button>
        </div>
        <div className="kx-dialog-body">
          <div className="kx-dialog-list">
            <div className="kx-field kx-search">
              <IconSearch size={15} />
              <input
                autoFocus
                value={q}
                onChange={(e) => setQ(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && items[0]) {
                    e.preventDefault()
                    setRow(pick(items[0].name))
                  }
                }}
                placeholder="Search, e.g. average, rate…"
                aria-label="Search aggregations"
              />
            </div>
            <div className="kx-dialog-scroll" role="listbox" aria-label="Aggregations">
              {items.length === 0 && <div className="kx-q-hint p-2">No aggregation matches “{q}”.</div>}
              {items.map((c, i) => (
                <div key={c.name}>
                  {(i === 0 || items[i - 1].group !== c.group) && <div className="kx-cat-head">{c.group.toUpperCase()}</div>}
                  <button
                    type="button"
                    role="option"
                    aria-selected={c.name === row.name}
                    className={`kx-cat-item${c.name === row.name ? ' on' : ''}`}
                    onClick={() => setRow(pick(c.name))}
                    onDoubleClick={() => onSave(pick(c.name))}
                  >
                    <span className="fw-semibold">{c.title}</span>
                    <span className="kx-q-hint">{c.desc}</span>
                  </button>
                </div>
              ))}
            </div>
          </div>
          <div className="kx-dialog-settings">
            <div className="d-flex flex-column gap-1">
              <span className="kx-q-hint fw-bold">SELECTED</span>
              <span className="kx-display" style={{ fontSize: 22, fontWeight: 700 }}>
                {sel.title}
              </span>
              <span className="kx-q-hint" style={{ fontSize: 13 }}>
                {sel.desc}
              </span>
            </div>
            {kind === 'percentile' && (
              <label className="kx-set-label">
                Percentile (0 to 100)
                <input
                  type="number"
                  min={0}
                  max={100}
                  step="any"
                  className="form-control"
                  style={{ width: 110 }}
                  value={+(row.param * 100).toFixed(4)}
                  onChange={(e) => setRow({ ...row, param: Number(e.target.value) / 100 })}
                />
              </label>
            )}
            {(kind === 'range' || kind === 'percentile' || kind === 'twa') && (
              <>
                <div className="d-flex flex-column gap-2">
                  <label htmlFor="kx-every" className="kx-set-label m-0">
                    One value every
                  </label>
                  <div className="d-flex gap-2 flex-wrap align-items-center">
                    <input
                      id="kx-every"
                      type="number"
                      min={1}
                      className="form-control"
                      style={{ width: 80 }}
                      value={row.value}
                      onChange={(e) => setRow({ ...row, value: Number(e.target.value) })}
                    />
                    {unitPills(row.unit, (unit) => setRow({ ...row, unit }))}
                  </div>
                </div>
                {kind === 'twa' ? (
                  <div className="d-flex flex-column gap-2">
                    <HelpLabel topic="queryTwaBetween" inside>Between two readings</HelpLabel>
                    <div role="group" aria-label="Between two readings" className="kx-seg wrap">
                      {TWA_BETWEEN.map((b) => (
                        <button
                          key={b.param}
                          type="button"
                          className={row.param === b.param ? 'on' : ''}
                          onClick={() => setRow({ ...row, param: b.param })}
                        >
                          {b.label}
                        </button>
                      ))}
                    </div>
                  </div>
                ) : (
                  <div className="d-flex flex-column gap-2">
                    <span className="kx-set-label">Slot timestamps</span>
                    <div role="group" aria-label="Slot timestamps" className="kx-seg wrap">
                      {ALIGN.map((a) => (
                        <button
                          key={a.value}
                          type="button"
                          className={row.align === a.value ? 'on' : ''}
                          onClick={() => setRow({ ...row, align: a.value })}
                        >
                          {a.label}
                        </button>
                      ))}
                    </div>
                  </div>
                )}
              </>
            )}
            {kind === 'unit' && (
              <div className="d-flex flex-column gap-2">
                <span className="kx-set-label">Per</span>
                {unitPills(row.unit, (unit) => setRow({ ...row, unit }))}
              </div>
            )}
            {(kind === 'factor' || kind === 'divisor' || kind === 'size') && (
              <label className="kx-set-label">
                {kind === 'factor' ? 'Factor' : kind === 'divisor' ? 'Divide by' : 'Readings to average'}
                <input
                  type="number"
                  step="any"
                  className="form-control"
                  style={{ width: 130 }}
                  value={row.param}
                  onChange={(e) => setRow({ ...row, param: Number(e.target.value) })}
                />
              </label>
            )}
            {kind === 'none' && <p className="m-0 kx-q-hint">No settings needed.</p>}
            <div className="flex-fill" />
            <div className="kx-chip p-2 px-3" style={{ fontSize: 13 }}>
              <span className="kx-q-hint">Preview: </span>
              <strong>
                {kind === 'percentile' ? detail : `${sel.title} ${detail === 'no settings' ? '' : detail}`}
              </strong>
            </div>
          </div>
        </div>
        <div className="kx-dialog-foot">
          <button type="button" className="btn btn-outline-secondary kx-btn-44" onClick={onClose}>
            Cancel
          </button>
          <button type="button" className="kx-primary kx-btn-44 px-4" onClick={() => onSave(row)}>
            {adding ? 'Add aggregator' : 'Save'}
          </button>
        </div>
      </div>
    </div>
  )
}

type View = 'Line' | 'Area' | 'Table'

/** Query explorer: the query on the left (collapsible), the answer on the right. */
/** datetime-local value for a time in ms, in local time. */
function noteInput(ms: number): string {
  const d = new Date(ms - new Date(ms).getTimezoneOffset() * 60_000)
  return d.toISOString().slice(0, 16)
}

/** Add an annotation to the charted metric (or to every metric). */
function NoteDialog(props: { metric: string; defaultTime?: number; onClose: () => void; onSaved: () => void }) {
  const [text, setText] = useState('')
  const [start, setStart] = useState(() => noteInput(props.defaultTime ?? Date.now()))
  const [end, setEnd] = useState('')
  const [all, setAll] = useState(false)
  const [labels, setLabels] = useState('')
  const save = useMutation({
    mutationFn: () =>
      api.addAnnotation({
        metric: all ? null : props.metric,
        start: new Date(start).getTime(),
        end: end ? new Date(end).getTime() : null,
        text,
        labels: labels.split(',').map((l) => l.trim()).filter(Boolean),
      }),
    onSuccess: props.onSaved,
  })
  return (
    <Modal show onHide={props.onClose} centered>
      <Form
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        <Modal.Header closeButton>
          <Modal.Title>Add a note</Modal.Title>
        </Modal.Header>
        <Modal.Body>
          <Form.Group className="mb-2">
            <Form.Label className="small">Note</Form.Label>
            <Form.Control value={text} onChange={(e) => setText(e.target.value)} maxLength={4096} required autoFocus />
          </Form.Group>
          <div className="d-flex gap-2 mb-2">
            <Form.Group className="flex-fill">
              <Form.Label className="small">From</Form.Label>
              <Form.Control type="datetime-local" value={start} onChange={(e) => setStart(e.target.value)} required />
            </Form.Group>
            <Form.Group className="flex-fill">
              <Form.Label className="small">To (optional)</Form.Label>
              <Form.Control type="datetime-local" value={end} onChange={(e) => setEnd(e.target.value)} />
            </Form.Group>
          </div>
          <Form.Group className="mb-2">
            <Form.Label className="small">Labels, comma separated</Form.Label>
            <Form.Control value={labels} placeholder="maintenance" onChange={(e) => setLabels(e.target.value)} />
          </Form.Group>
          <Form.Check
            id="note-all"
            label="On every metric, not only this one"
            checked={all}
            onChange={(e) => setAll(e.target.checked)}
          />
          {save.isError && <Alert variant="danger" className="mt-2 mb-0">{save.error.message}</Alert>}
        </Modal.Body>
        <Modal.Footer>
          <Button variant="link" onClick={props.onClose}>
            Cancel
          </Button>
          <Button type="submit" disabled={save.isPending || !text.trim()}>
            Save note
          </Button>
        </Modal.Footer>
      </Form>
    </Modal>
  )
}

/** A table cell: text and booleans as they are, numbers formatted, the start of an array. */
function cell(raw: PointValue | undefined, y: number | null): string {
  if (typeof raw === 'string') return raw
  if (typeof raw === 'boolean') return String(raw)
  if (Array.isArray(raw)) return arrayText(raw)
  return y == null ? '' : y.toLocaleString(undefined, { maximumFractionDigits: 3 })
}

/** Most events drawn on one chart. */
const MAX_EVENTS = 500

/** The events of a chart's period, and which of them to show. */
function useChartEvents(span: number[] | null) {
  const [on, setOn] = useState(() => localStorage.getItem('kairox-query-events') === '1')
  const [streams, setStreams] = useState<string[]>([])
  const [source, setSource] = useState('')
  const [severity, setSeverity] = useState('')
  useEffect(() => localStorage.setItem('kairox-query-events', on ? '1' : '0'), [on])
  const addon = useQuery({ queryKey: ['events-addon'], queryFn: api.eventsAddon, enabled: on, staleTime: 30_000 })
  const known = useQuery({ queryKey: ['event-streams'], queryFn: api.eventStreams, enabled: on && !!addon.data?.status })
  const found = useQuery({
    queryKey: ['chart-events', span?.[0], span?.[1], streams, source, severity],
    queryFn: () =>
      api.events(
        {
          streams,
          from: new Date(span![0]).toISOString(),
          to: new Date(span![1]).toISOString(),
          sources: source ? [source] : undefined,
          severity_min: severity ? Number(severity) : undefined,
        },
        MAX_EVENTS,
      ),
    enabled: on && !!span && !!addon.data?.status,
    retry: false,
  })
  return { on, setOn, streams, setStreams, source, setSource, severity, setSeverity, addon, known, found }
}

/** Under the title while events are on: which ones, and how many. */
function ChartEvents({ ev }: { ev: ReturnType<typeof useChartEvents> }) {
  const { addon, found } = ev
  // Applied when done typing: each change is a search.
  const [source, setSource] = useState(ev.source)
  const [severity, setSeverity] = useState(ev.severity)
  const apply = () => {
    ev.setSource(source.trim())
    ev.setSeverity(severity)
  }
  if (addon.data && !addon.data.status)
    return (
      <div className="kx-chart-events kx-sub">
        Events need the KairoX Events add-on, which is not installed or does not answer. <Link to="/events/addon">Open the add-on</Link>
      </div>
    )
  const n = found.data?.events.length ?? 0
  return (
    <form
      className="kx-chart-events"
      aria-label="Events on the chart"
      onSubmit={(e) => {
        e.preventDefault()
        apply()
      }}
    >
      <div style={{ width: 200 }}>
        <MultiCombobox
          values={ev.streams}
          onChange={ev.setStreams}
          options={(ev.known.data ?? []).map((s) => s.name)}
          placeholder="All streams"
          ariaLabel="Event streams"
        />
      </div>
      <Form.Control
        size="sm"
        style={{ width: 190 }}
        value={source}
        onChange={(e) => setSource(e.target.value)}
        onBlur={apply}
        placeholder="Source (full name)"
        aria-label="Event source"
      />
      <Form.Control
        size="sm"
        type="number"
        min={1}
        max={1000}
        style={{ width: 120 }}
        value={severity}
        onChange={(e) => setSeverity(e.target.value)}
        onBlur={apply}
        placeholder="Severity from"
        aria-label="Event severity from"
      />
      <button type="submit" hidden />
      <span className="kx-sub" role="status">
        {found.isError
          ? `Could not load events: ${found.error.message}`
          : found.data
            ? found.data.next
              ? `The newest ${n.toLocaleString()} events. Choose fewer to see older ones.`
              : `${n.toLocaleString()} ${n === 1 ? 'event' : 'events'}`
            : found.isFetching
              ? 'Loading events…'
              : ''}
      </span>
    </form>
  )
}

export default function QueryExplorer() {
  const [params, setParams] = useSearchParams()
  const [state, setState] = useState<ExplorerState>(() => decodeState(params.get('q')))
  const [collapsed, setCollapsed] = useState(() => localStorage.getItem('kairox-query-collapsed') === '1')
  const [view, setView] = useState<View>('Line')
  // By label, so lines stay hidden when the query runs again or the table was shown in between.
  const [hidden, setHidden] = useState<ReadonlySet<string>>(new Set())
  const [noteOpen, setNoteOpen] = useState(false)
  const [dialog, setDialog] = useState<{ idx: number; row: AggRow } | null>(null)
  const update = (patch: Partial<ExplorerState>) => setState((s) => ({ ...s, ...patch }))
  useEffect(() => localStorage.setItem('kairox-query-collapsed', collapsed ? '1' : '0'), [collapsed])

  const metrics = useQuery({ queryKey: ['metricnames'], queryFn: api.metricNames })
  const metric = state.metric.trim()
  const tagQuery = useMemo(() => buildQuery({ ...state, tags: [], groups: [], aggregators: [] }), [state])
  const tags = useQuery({
    queryKey: ['tags', metric, tagQuery.start_relative, tagQuery.start_absolute, tagQuery.end_absolute],
    queryFn: () => api.queryTags(tagQuery),
    enabled: metric.length > 0 && (metrics.data?.includes(metric) ?? false),
  })
  const tagKeys = useMemo(() => Object.keys(tags.data ?? {}).sort(), [tags.data])

  const run = useMutation({
    mutationFn: async (s: ExplorerState) => {
      setParams({ q: encodeState(s) }, { replace: true })
      const t0 = performance.now()
      const r = await api.query(buildQuery(s))
      return { response: r, t0, receivedMs: performance.now() - t0, state: s }
    },
  })
  const runNow = () => {
    if (metric) run.mutate(state)
  }
  const result = run.data?.response.queries[0]
  const results = useMemo(() => result?.results ?? [], [result])
  const data = useMemo(() => alignSeries(results), [results])
  const series = useMemo<SeriesStyle[]>(
    () => seriesLabels(results).map((label) => ({ label, area: view === 'Area' })),
    [results, view],
  )
  const lines = useMemo(() => legendNames(results), [results])
  // Response time: from pressing Run until the result is on the screen.
  const [drawn, setDrawn] = useState<{ of: unknown; ms: number } | null>(null)
  useEffect(() => {
    const of = run.data
    if (!of) return
    let timer: number | undefined
    const done = () => setDrawn({ of, ms: performance.now() - of.t0 })
    // A frame callback runs before the browser paints, a timer set in it after. A hidden tab gets no frames.
    const frame = document.hidden ? undefined : requestAnimationFrame(() => (timer = window.setTimeout(done)))
    if (frame === undefined) timer = window.setTimeout(done)
    return () => {
      if (frame !== undefined) cancelAnimationFrame(frame)
      window.clearTimeout(timer)
    }
  }, [run.data])
  const queryMs = run.data?.response.queryMs
  const responseMs = run.data && drawn?.of === run.data ? drawn.ms : undefined
  const flags = useMemo(() => qualityFlags(results), [results])
  const raw = useMemo(() => rawValues(results), [results])
  const span = data[0].length ? [data[0][0] * 1000, data[0][data[0].length - 1] * 1000] : null
  const notes = useQuery({
    queryKey: ['annotations', run.data?.state.metric, span?.[0], span?.[1]],
    queryFn: () => api.annotations([run.data!.state.metric], span![0], span![1]),
    enabled: !!span && !!run.data,
  })
  const ev = useChartEvents(span)
  const events = ev.on ? ev.found.data?.events : undefined
  const [event, setEvent] = useState<EventRecord | null>(null)
  const shownEvent = event && events?.includes(event) ? event : null
  // Events first: a click names an event by its place.
  const marks = useMemo<Mark[]>(
    () => [
      ...(events ?? []).map((e) => ({
        start: Date.parse(e.time) / 1000,
        label: eventTitle(e),
        event: { detail: [eventTime(e.time), e.source, e.user && `by ${e.user}`].filter(Boolean).join(' · ') },
      })),
      ...(notes.data ?? []).map((a) => ({
        start: a.start / 1000,
        end: a.end == null ? undefined : a.end / 1000,
        label: a.text,
      })),
    ],
    [notes.data, events],
  )
  const points = data[0].length
  // Arrays have no line to draw.
  const table = view === 'Table' || onlyArrays(results)
  const drawnLines = drawnResults(results).filter(Boolean).length
  const held = results.reduce((n, r) => n + r.values.length, 0)
  const summary = useMemo(() => {
    let n = 0
    let sum = 0
    let max = -Infinity
    let min = Infinity
    for (const ys of data.slice(1) as (number | null)[][])
      for (const v of ys)
        if (v != null) {
          n++
          sum += v
          if (v > max) max = v
          if (v < min) min = v
        }
    return { n, avg: n ? sum / n : 0, max, min }
  }, [data])

  const setTag = (i: number, r: TagRow) => update({ tags: state.tags.map((t, j) => (j === i ? r : t)) })
  const setGroup = (i: number, r: GroupRow) => update({ groups: state.groups.map((g, j) => (j === i ? r : g)) })
  const moveAgg = (i: number, d: number) => {
    const a = [...state.aggregators]
    ;[a[i], a[i + d]] = [a[i + d], a[i]]
    update({ aggregators: a })
  }
  const usesSlots = state.aggregators.some((a) => ['range', 'percentile', 'twa'].includes(AGGREGATORS[a.name]))
  const across = acrossOf(state)
  const toggleAcross = (name: AcrossName) =>
    update({
      across: ACROSS.map((a) => a.name).filter((n) => (n === name ? !across.includes(n) : across.includes(n))),
    })
  const taking = useMemo(() => seriesTaking(results), [results])
  const filters = state.tags.filter((t) => t.key && t.values.length).length

  return (
    <div
      className="kx-q"
      onKeyDown={(e) => {
        if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
          e.preventDefault()
          runNow()
        }
      }}
    >
      {collapsed ? (
        <section className="kx-glass kx-rail" aria-label="Query builder, collapsed">
          <button
            type="button"
            className="kx-rail-btn kx-primary"
            onClick={() => setCollapsed(false)}
            aria-label="Expand query panel"
            title="Expand panel"
          >
            <IconLayoutSidebarLeftExpand size={18} />
          </button>
          <span className="kx-rail-text fw-bold">{metric || 'No metric'}</span>
          <span className="kx-rail-text kx-q-hint">
            {rangeLabel(state.range)} · {state.groups.length} group · {state.aggregators.length} agg · {filters} tags
          </span>
          <span className="flex-fill" />
          <button
            type="button"
            className="kx-icon-btn"
            style={{ width: 40, height: 40 }}
            onClick={runNow}
            disabled={!metric}
            aria-label="Run query"
            title="Run query"
          >
            <IconPlayerPlayFilled size={14} />
          </button>
        </section>
      ) : (
        <form
          className="kx-glass kx-q-form"
          aria-label="Query builder"
          onSubmit={(e) => {
            e.preventDefault()
            runNow()
          }}
        >
          <div className="d-flex align-items-center gap-2 px-3 pt-3">
            <span className="kx-q-hint fw-bold me-auto" style={{ letterSpacing: '.5px' }}>
              QUERY
            </span>
            <button
              type="button"
              className="kx-icon-btn"
              style={{ width: 34, height: 34, borderRadius: 10 }}
              onClick={() => setCollapsed(true)}
              aria-label="Collapse query panel"
              title="Collapse panel"
            >
              <IconLayoutSidebarLeftCollapse size={16} />
            </button>
          </div>
          <div className="kx-q-scroll">
            <div className="kx-q-section position-relative" style={{ zIndex: 5 }}>
              <div className="kx-help-label mb-0">
                <span className="kx-q-label">Metric</span>
                <Help topic="queryMetric" />
              </div>
              <Combobox
                value={state.metric}
                free
                size="md"
                options={metrics.data ?? []}
                onChange={(v) => update({ metric: v })}
                onOpen={() => void metrics.refetch()}
                placeholder={metrics.isLoading ? 'Loading…' : 'Search metrics'}
                ariaLabel="Metric"
              />
              {metrics.isError && <span className="kx-q-hint">Could not load metric names: {metrics.error.message}</span>}
            </div>

            <TimeRange range={state.range} onChange={(range) => update({ range })} />

            <Section
              title="Group by"
              help="queryGroupBy"
              count={state.groups.length}
              onAdd={() => update({ groups: [...state.groups, newGroup()] })}
              addLabel="Add group by"
            >
              {state.groups.map((g, i) => (
                <GroupRowEditor
                  key={i}
                  row={g}
                  tagKeys={tagKeys}
                  onChange={(r) => setGroup(i, r)}
                  onRemove={() => update({ groups: state.groups.filter((_, j) => j !== i) })}
                />
              ))}
              {state.groups.length === 0 && <span className="kx-q-hint">All series combined into one line.</span>}
            </Section>

            <Section
              title="Aggregators"
              help="queryAggregators"
              count={state.aggregators.length}
              hint={across.length ? 'on each series, top to bottom' : 'top to bottom'}
              onAdd={() => setDialog({ idx: -1, row: newAggregator() })}
              addLabel="Add aggregator"
            >
              {state.aggregators.map((a, i) => (
                <div className="kx-row" key={i}>
                  <span aria-hidden="true" className="kx-step">
                    {i + 1}
                  </span>
                  <button
                    type="button"
                    className="kx-agg-btn"
                    onClick={() => setDialog({ idx: i, row: a })}
                    aria-label={`Edit ${BY_NAME[a.name].title}`}
                  >
                    <span className="fw-bold">{BY_NAME[a.name].title}</span>
                    <span className="kx-q-hint text-truncate">{aggDetail(a)}</span>
                  </button>
                  <button
                    type="button"
                    className="kx-row-btn"
                    disabled={i === 0}
                    onClick={() => moveAgg(i, -1)}
                    aria-label={`Move ${a.name} up`}
                  >
                    <IconChevronUp size={14} stroke={2.6} />
                  </button>
                  <button
                    type="button"
                    className="kx-row-btn"
                    disabled={i === state.aggregators.length - 1}
                    onClick={() => moveAgg(i, 1)}
                    aria-label={`Move ${a.name} down`}
                  >
                    <IconChevronDown size={14} stroke={2.6} />
                  </button>
                  <RemoveBtn
                    onClick={() => update({ aggregators: state.aggregators.filter((_, j) => j !== i) })}
                    label={`Remove ${a.name}`}
                  />
                </div>
              ))}
              {state.aggregators.length === 0 && (
                <span className="kx-q-hint">Raw points. Fine for short ranges, slow for long ones.</span>
              )}
              {usesSlots && (
                <div className="d-flex align-items-center gap-2">
                  <span className="kx-q-hint text-nowrap">Slot time zone</span>
                  <div className="flex-fill min-w-0">
                    <Combobox
                      value={state.timeZone}
                      options={allTimeZones()}
                      onChange={(z) => update({ timeZone: z })}
                      placeholder="UTC"
                      ariaLabel="Time zone"
                    />
                  </div>
                </div>
              )}
            </Section>

            {canCombine(state.aggregators) && (
              <Section title="Across series" help="queryAcross" hint="then combine the series">
                <div role="group" aria-label="Combine series by" className="kx-seg wrap align-self-start">
                  <button type="button" aria-pressed={!across.length} className={across.length ? '' : 'on'} onClick={() => update({ across: [] })}>
                    Off
                  </button>
                  {ACROSS.map((a) => (
                    <button
                      key={a.name}
                      type="button"
                      aria-pressed={across.includes(a.name)}
                      className={across.includes(a.name) ? 'on' : ''}
                      onClick={() => toggleAcross(a.name)}
                    >
                      {a.title}
                    </button>
                  ))}
                </div>
                <span className="kx-q-hint">
                  {across.length
                    ? 'Per time slot, one line for each choice. Pick several to compare.'
                    : 'Readings of all series in a group are mixed before the aggregators run.'}
                </span>
              </Section>
            )}

            <Section
              title="Tags"
              help="queryTags"
              count={filters}
              hint="only matching series"
              onAdd={() => update({ tags: [...state.tags, { key: '', values: [] }] })}
              addLabel="Add tag filter"
            >
              {state.tags.map((t, i) => (
                <div className="kx-row" key={i}>
                  <div style={{ flex: '0 0 112px' }} className="min-w-0">
                    <Combobox
                      value={t.key}
                      options={tagKeys}
                      free
                      onChange={(key) => setTag(i, { key, values: [] })}
                      placeholder="tag"
                      ariaLabel="Tag name"
                    />
                  </div>
                  <span aria-hidden="true" className="kx-q-hint fw-bold">
                    =
                  </span>
                  <div className="flex-fill min-w-0">
                    <MultiCombobox
                      values={t.values}
                      options={tags.data?.[t.key] ?? []}
                      onChange={(values) => setTag(i, { ...t, values })}
                      placeholder={t.key ? `any of ${(tags.data?.[t.key] ?? []).length}` : 'pick a tag first'}
                      ariaLabel="Tag values"
                    />
                  </div>
                  <RemoveBtn
                    onClick={() => update({ tags: state.tags.filter((_, j) => j !== i) })}
                    label="Remove tag filter"
                  />
                </div>
              ))}
              {state.tags.length === 0 && <span className="kx-q-hint">No filter: every series of this metric.</span>}
            </Section>
          </div>
          <div className="kx-q-foot">
            <button type="submit" className="kx-primary kx-run" disabled={run.isPending || !metric}>
              <IconPlayerPlayFilled size={15} />
              {run.isPending ? 'Running…' : 'Run query'}
            </button>
          </div>
        </form>
      )}

      {noteOpen && run.data && (
        <NoteDialog
          metric={run.data.state.metric}
          defaultTime={span?.[1]}
          onClose={() => setNoteOpen(false)}
          onSaved={() => {
            setNoteOpen(false)
            void notes.refetch()
          }}
        />
      )}
      <section className="kx-glass kx-q-result" aria-label="Query result">
        <div className="d-flex flex-wrap align-items-center gap-3">
          <div className="d-flex flex-column gap-1 me-auto min-w-0">
            <h2 className="m-0 text-truncate" style={{ fontSize: 17, fontWeight: 700, fontFamily: 'inherit' }}>
              {run.data ? run.data.state.metric : metric || 'No query yet'}
            </h2>
            <span className="kx-sub text-truncate" style={{ fontSize: 12.5 }}>
              {run.data
                ? `${rangeLabel(run.data.state.range)} · ${aggChain(run.data.state.aggregators, acrossOf(run.data.state))}`
                : 'Pick a metric and press Run query (Ctrl+Enter).'}
            </span>
            {run.data && (
              <span className="kx-sub d-flex flex-wrap align-items-center column-gap-3" style={{ fontSize: 12.5 }}>
                {queryMs != null && (
                  <span>
                    Query time <strong className="kx-num">{duration(queryMs)}</strong>
                  </span>
                )}
                <span
                  title={
                    queryMs != null && responseMs != null
                      ? `Query ${duration(queryMs)}, sending and reading the answer ${duration(Math.max(0, run.data.receivedMs - queryMs))}, drawing ${duration(responseMs - run.data.receivedMs)}`
                      : undefined
                  }
                >
                  Response time <strong className="kx-num">{responseMs == null ? '…' : duration(responseMs)}</strong>
                </span>
                <Help topic="queryTimes" />
              </span>
            )}
          </div>
          {run.data && (
            <div className="kx-seg big">
              <button type="button" onClick={() => setNoteOpen(true)} title="Add an annotation to this chart">
                <IconNote size={15} /> Note
              </button>
              <button
                type="button"
                className={ev.on ? 'on' : ''}
                aria-pressed={ev.on}
                onClick={() => ev.setOn(!ev.on)}
                title={ev.on ? 'Hide events' : 'Show events on this chart'}
              >
                <IconBolt size={15} /> Events
              </button>
            </div>
          )}
          {run.data && <Help topic="queryEvents" />}
          <div role="group" aria-label="Chart style" className="kx-seg big">
            {(['Line', 'Area', 'Table'] as View[]).map((v) => (
              <button key={v} type="button" className={(table ? 'Table' : view) === v ? 'on' : ''} onClick={() => setView(v)}>
                {v}
              </button>
            ))}
          </div>
        </div>
        {ev.on && points > 0 && !table && <ChartEvents ev={ev} />}
        {run.data?.response.partial && (
          <Alert variant="warning" className="mb-2">
            Storage could not be reached: these are only the points still waiting in the write-ahead log. Older
            points are missing until storage is back.
          </Alert>
        )}
        {run.isError && (
          <div className="kx-auth-error" role="alert">
            {run.error.message}
          </div>
        )}
        {!result && !run.isError && (
          <div className="kx-empty">
            <IconSearch size={34} stroke={1.3} />
            <div className="fw-semibold" style={{ color: 'var(--kx-text)' }}>
              {run.isPending ? 'Running the query…' : 'Nothing to show yet'}
            </div>
            <div className="small">The chart and the numbers appear here.</div>
          </div>
        )}
        {result && points === 0 && <div className="kx-empty">No data in this time range.</div>}
        {result && points > 0 && !table && (
          <div className="kx-chart-with-event">
            <TimeChart
              data={data}
              series={series}
              marks={marks}
              onMark={(i) => setEvent(events?.[i] ?? null)}
              list={lines}
              hidden={hidden}
              onHidden={setHidden}
            />
            {shownEvent && <EventDetails e={shownEvent} close={() => setEvent(null)} />}
          </div>
        )}
        {result && points > 0 && table && (
          <div className="kx-table-wrap">
            <table className="table table-sm mb-0">
              <thead>
                <tr>
                  <th>Time</th>
                  {series.map((s) => (
                    <th key={s.label} className="text-end">
                      {s.label}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {data[0].slice(0, 2000).map((t, i) => (
                  <tr key={t}>
                    <td className="text-nowrap">{new Date(t * 1000).toLocaleString()}</td>
                    {data.slice(1).map((ys, j) => {
                      const q = flags[j]?.get(t * 1000)
                      return (
                        <td key={j} className="text-end kx-num">
                          {cell(raw[j]?.get(t * 1000), ys[i] ?? null)}
                          {q && (
                            <span
                              className="kx-badge ms-2"
                              style={{ color: q === 'bad' ? 'var(--kx-bad)' : 'var(--kx-warn)' }}
                            >
                              {q}
                            </span>
                          )}
                        </td>
                      )
                    })}
                  </tr>
                ))}
              </tbody>
            </table>
            {points > 2000 && (
              <div className="kx-q-hint p-2">Showing the first 2,000 of {points.toLocaleString()} rows.</div>
            )}
          </div>
        )}
        {result && (
          <div className="kx-stats">
            <div className="kx-chip">
              <div className="kx-q-hint">Points read</div>
              <div className="kx-stat-val">{result.sample_size.toLocaleString()}</div>
            </div>
            <div className="kx-chip">
              <div className="kx-q-hint">Average of {drawnLines} {drawnLines === 1 ? 'line' : 'lines'}</div>
              <div className="kx-stat-val">{summary.n ? num(summary.avg) : '–'}</div>
            </div>
            <div className="kx-chip">
              <div className="kx-q-hint">Lowest · highest</div>
              <div className="kx-stat-val">{summary.n ? `${num(summary.min)} · ${num(summary.max)}` : '–'}</div>
            </div>
            <div className="kx-chip">
              <div className="kx-q-hint">Values shown</div>
              <div className="kx-stat-val">{(table ? held : summary.n).toLocaleString()}</div>
            </div>
            {taking && (
              <div className="kx-chip" title="How many series had a value in each time slot">
                <div className="kx-q-hint">{taking.missing ? 'Some series missing' : 'Series per slot'}</div>
                <div className="kx-stat-val">
                  {taking.min === taking.max ? taking.max : `${taking.min} to ${taking.max}`}
                </div>
              </div>
            )}
          </div>
        )}
      </section>

      {dialog && (
        <AggDialog
          initial={dialog.row}
          adding={dialog.idx < 0}
          onClose={() => setDialog(null)}
          onSave={(row) => {
            update({
              aggregators:
                dialog.idx < 0
                  ? [...state.aggregators, row]
                  : state.aggregators.map((a, j) => (j === dialog.idx ? row : a)),
            })
            setDialog(null)
          }}
        />
      )}
    </div>
  )
}
