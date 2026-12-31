// Events section, Alarms: what is open now, and the history of one alarm.
// KairoX keeps what senders report; nothing here changes the plant.

import { IconX } from '@tabler/icons-react'
import { keepPreviousData, useQuery } from '@tanstack/react-query'
import { type ReactNode, useState } from 'react'
import { Alert, Badge, Card, Form, Table } from 'react-bootstrap'
import { type AlarmRecord, api } from '../api/client.ts'
import { MultiCombobox } from '../components/Combobox.tsx'
import { Help } from '../components/Help.tsx'
import { SubPageHeader } from '../components/SectionLayout.tsx'
import { actionText, alarmState, duration, reading, setAside } from '../events/alarm.ts'
import { eventTime } from '../events/format.ts'
import { WithAddon, useSettled } from './Events.tsx'
import { errorText } from './Security.tsx'

/** Most alarms to list. A list this long is not read to its end. */
const SHOWN = 500

/** To the minute: the steps show the exact time. */
const sinceText = (iso: string) => new Date(iso).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })

const keyOf = (a: AlarmRecord) => `${a.stream}\n${a.alarm}\n${a.branch}`

export function AlarmsPage() {
  return (
    <>
      <SubPageHeader title="Alarms" help="alarms">
        Open now, as the control system reported it. The most severe first.
      </SubPageHeader>
      <WithAddon>
        <OpenAlarms />
      </WithAddon>
    </>
  )
}

function State({ a }: { a: AlarmRecord }) {
  const s = alarmState(a)
  const aside = setAside(a)
  return (
    <>
      <Badge bg={s.tone} text={s.tone === 'secondary' ? 'dark' : 'white'}>
        {s.text}
      </Badge>
      {aside && (
        <Badge bg="secondary" text="dark" className="ms-1">
          {aside}
        </Badge>
      )}
    </>
  )
}

function OpenAlarms() {
  const [streams, setStreams] = useState<string[]>([])
  const [severity, setSeverity] = useState('')
  const [unseen, setUnseen] = useState(false)
  const [aside, setAsideToo] = useState(false)
  const [open, setOpen] = useState<AlarmRecord | null>(null)
  const from = useSettled(severity)
  const known = useQuery({ queryKey: ['event-streams'], queryFn: api.eventStreams, refetchInterval: 60_000 })
  const found = useQuery({
    queryKey: ['alarms', streams, from, unseen, aside],
    queryFn: () =>
      api.openAlarms(
        {
          streams,
          severity_min: from ? Number(from) : undefined,
          state: {
            ...(unseen && { acknowledged: false }),
            ...(!aside && { shelved: false, suppressed: false, out_of_service: false }),
          },
        },
        SHOWN,
      ),
    placeholderData: keepPreviousData,
    refetchInterval: 5000,
    retry: false,
  })
  const alarms = found.data?.alarms ?? []
  const total = found.data?.total ?? 0
  const waiting = found.data?.waiting ?? 0
  const filtered = streams.length > 0 || !!from || unseen

  return (
    <div className="kx-events">
      <Card className="kx-events-list">
        <Card.Header className="d-flex flex-wrap gap-3 align-items-center">
          <div style={{ width: 200 }}>
            <MultiCombobox
              values={streams}
              onChange={setStreams}
              options={(known.data ?? []).map((s) => s.name)}
              placeholder="All streams"
              ariaLabel="Streams"
            />
          </div>
          <div className="d-flex align-items-center gap-1">
            <Form.Control
              size="sm"
              type="number"
              min={1}
              max={1000}
              style={{ width: 120 }}
              value={severity}
              onChange={(e) => setSeverity(e.target.value)}
              placeholder="Severity from"
              aria-label="Severity from"
            />
            <Help topic="eventSeverity" />
          </div>
          <Form.Check
            type="switch"
            id="al-unseen"
            className="mb-0"
            label="Only not acknowledged"
            checked={unseen}
            onChange={(e) => setUnseen(e.target.checked)}
          />
          <div className="d-flex align-items-center gap-1">
            <Form.Check
              type="switch"
              id="al-aside"
              className="mb-0"
              label="Also those set aside"
              checked={aside}
              onChange={(e) => setAsideToo(e.target.checked)}
            />
            <Help topic="alarmSetAside" />
          </div>
        </Card.Header>
        <Table responsive hover className="card-table table-vcenter mb-0 small">
          <thead>
            <tr>
              <th>State</th>
              <th>Severity</th>
              <th>Alarm</th>
              <th style={{ minWidth: 150 }}>Message</th>
              <th>Active since</th>
              {/* Beside the details there is no room for what they say too. */}
              {!open && (
                <>
                  <th>Reading</th>
                  <th>Acknowledged by</th>
                  <th>Stream</th>
                </>
              )}
            </tr>
          </thead>
          <tbody>
            {found.isError && (
              <tr>
                <td colSpan={open ? 5 : 8} className="text-danger">
                  {errorText(found.error)}
                </td>
              </tr>
            )}
            {!found.isError && alarms.length === 0 && (
              <tr>
                <td colSpan={open ? 5 : 8} className="text-secondary">
                  {found.isPending ? 'Loading…' : filtered ? 'No open alarms for this filter.' : 'No open alarms.'}
                </td>
              </tr>
            )}
            {!found.isError &&
              alarms.map((a) => (
                <tr
                  key={keyOf(a)}
                  className={open && keyOf(open) === keyOf(a) ? 'table-active' : undefined}
                  style={{ cursor: 'pointer' }}
                  onClick={() => setOpen(a)}
                >
                  <td className="text-nowrap">
                    <State a={a} />
                  </td>
                  <td className="kx-num">{a.severity}</td>
                  <td>
                    <button type="button" className="kx-linklike text-start font-monospace">
                      {a.name || a.alarm}
                    </button>
                  </td>
                  <td>{a.message}</td>
                  <td className="text-nowrap kx-num">{a.active_since && sinceText(a.active_since)}</td>
                  {!open && (
                    <>
                      <td className="text-nowrap">{reading(a)}</td>
                      <td>{a.acknowledged_by}</td>
                      <td className="text-secondary">{a.stream}</td>
                    </>
                  )}
                </tr>
              ))}
          </tbody>
        </Table>
        <Card.Footer className="small text-secondary">
          {found.data && !found.isError && (
            <>
              {total > alarms.length
                ? `The first ${alarms.length.toLocaleString()} of ${total.toLocaleString()} open alarms`
                : `${total.toLocaleString()} open`}
              {found.data.partial
                ? '. The database can’t be reached: only alarms with new steps are shown'
                : waiting > 0 && `. ${waiting.toLocaleString()} new steps still wait for the database, and are counted`}
            </>
          )}
        </Card.Footer>
      </Card>
      {open && (
        // The row's newest state; an alarm that closed keeps the last one we saw.
        <AlarmDetails
          key={keyOf(open)}
          a={alarms.find((a) => keyOf(a) === keyOf(open)) ?? open}
          gone={!!found.data && !found.isPlaceholderData && !alarms.some((a) => keyOf(a) === keyOf(open))}
          close={() => setOpen(null)}
        />
      )}
    </div>
  )
}

function AlarmDetails({ a, gone, close }: { a: AlarmRecord; gone: boolean; close: () => void }) {
  const history = useQuery({
    queryKey: ['alarm-history', a.stream, a.alarm],
    queryFn: () => api.alarmHistory(a.stream, a.alarm),
    refetchInterval: 10_000,
    retry: false,
  })
  const h = history.data
  const rows: [string, ReactNode][] = [
    ['Alarm', a.alarm],
    ['Source', a.source],
    ['Type', a.type],
    ['Severity', a.severity],
    ['Reading', reading(a)],
    ['Acknowledged by', a.acknowledged_by],
    ['Comment', a.comment],
    ['Stream', a.stream],
    ...Object.entries(a.attributes ?? {}).map(([k, v]): [string, ReactNode] => [
      k,
      typeof v === 'string' ? v : JSON.stringify(v),
    ]),
  ]
  return (
    <Card className="kx-events-detail kx-alarm-detail" role="region" aria-label="Alarm details">
      <Card.Header className="d-flex align-items-center gap-2">
        <Card.Title className="mb-0 text-break">{a.message || a.name || a.alarm}</Card.Title>
        <button type="button" className="kx-icon-btn plain ms-auto" onClick={close} aria-label="Close details">
          <IconX size={16} />
        </button>
      </Card.Header>
      <Card.Body>
        {gone ? (
          <p className="small text-secondary">No longer in the list. The history below shows what happened.</p>
        ) : (
          <p>
            <State a={a} />
          </p>
        )}
        <dl className="mb-0">
          {rows
            .filter(([, v]) => v !== undefined && v !== null && v !== '')
            .map(([k, v], i) => (
              <div key={`${i} ${k}`} className="mb-2">
                <dt className="small text-secondary fw-normal">{k}</dt>
                <dd className="mb-0 text-break">{v}</dd>
              </div>
            ))}
        </dl>
        <h3 className="h4 mt-3 mb-2">
          The last 30 days <Help topic="alarmHistory" />
        </h3>
        {history.isError && <Alert variant="danger">{errorText(history.error)}</Alert>}
        {h && !h.complete && (
          <p className="small text-secondary">This alarm has more than 10,000 steps. The oldest are left out.</p>
        )}
        <ul className="list-unstyled small mb-0">
          {h?.occurrences.toReversed().map((o, i) => (
            <li key={`${o.branch} ${o.raised ?? o.cleared ?? i}`} className="mb-2">
              <div className="kx-num">{o.raised ? eventTime(o.raised) : 'Start not reported'}</div>
              <div className="text-secondary">
                {o.seconds_active != null
                  ? `Active ${duration(o.seconds_active)}`
                  : o.cleared
                    ? `Cleared ${eventTime(o.cleared)}`
                    : o.lost
                      ? 'No longer reported, so the end is unknown'
                      : 'Not cleared yet'}
                {o.acknowledged
                  ? `, acknowledged${o.seconds_to_acknowledge != null ? ` after ${duration(o.seconds_to_acknowledge)}` : ''}${o.acknowledged_by ? ` by ${o.acknowledged_by}` : ''}`
                  : ', no acknowledgement reported'}
              </div>
            </li>
          ))}
        </ul>
        {!!h?.steps.length && (
          <>
            <h3 className="h4 mt-3 mb-2">Steps</h3>
            <ul className="list-unstyled small mb-0">
              {h.steps.slice(0, 200).map((s, i) => (
                <li key={`${s.time_us} ${i}`} className="mb-2">
                  <span className="kx-num text-secondary">{eventTime(s.time)}</span>
                  <div>
                    {actionText(s.action)}
                    {s.user && ` by ${s.user}`}
                    {s.station && ` at ${s.station}`}
                    {s.comment && `: “${s.comment}”`}
                  </div>
                </li>
              ))}
            </ul>
            {h.steps.length > 200 && <p className="small text-secondary">The newest 200 of {h.steps.length.toLocaleString()}.</p>}
          </>
        )}
      </Card.Body>
    </Card>
  )
}
