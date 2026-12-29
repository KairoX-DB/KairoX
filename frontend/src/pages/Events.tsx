// Events section: what connectors pushed to the optional KairoX Events add-on.
//   /events          search and look at events
//   /events/streams  the streams, and how long each is kept
//   /events/addon    install, update, configure and remove the add-on

import { IconDownload, IconRefresh, IconSearch, IconX } from '@tabler/icons-react'
import { keepPreviousData, useInfiniteQuery, useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { type ReactNode, useEffect, useState } from 'react'
import { Alert, Badge, Button, Card, Form, InputGroup, Modal, Table } from 'react-bootstrap'
import { Link } from 'react-router'
import { type EventRecord, type EventStream, api } from '../api/client.ts'
import { useAuth } from '../auth.tsx'
import { MultiCombobox } from '../components/Combobox.tsx'
import { Help, HelpLabel } from '../components/Help.tsx'
import { SubPageHeader } from '../components/SectionLayout.tsx'
import { Select } from '../components/Select.tsx'
import { csv, eventTime } from '../events/format.ts'
import { errorText } from './Security.tsx'

const PAGE = 200

const PERIODS = [
  { value: 1, label: 'Last hour' },
  { value: 24, label: 'Last 24 hours' },
  { value: 168, label: 'Last 7 days' },
  { value: 720, label: 'Last 30 days' },
  { value: 8760, label: 'Last year' },
  { value: 0, label: 'From … to' },
]

function useAddon(every?: number) {
  return useQuery({ queryKey: ['events-addon'], queryFn: api.eventsAddon, refetchInterval: every ?? 30_000 })
}

/** The page, or why there is nothing to show: the add-on is not there. */
function WithAddon({ children }: { children: ReactNode }) {
  const addon = useAddon()
  const { isAdmin } = useAuth()
  if (addon.isPending) return null
  if (addon.isError) return <Alert variant="danger">{errorText(addon.error)}</Alert>
  const s = addon.data.status
  if (!s) {
    const stopped = addon.data.container?.installed
    return (
      <div className="kx-glass kx-panel kx-empty">
        <div className="fw-semibold" style={{ color: 'var(--kx-text)', fontSize: 16 }}>
          {stopped ? 'The KairoX Events add-on does not answer' : 'KairoX Events is not installed'}
        </div>
        <div className="mt-1 mb-3" style={{ maxWidth: 460 }}>
          Events, such as operator actions and system messages, are saved by an optional add-on.
          {!isAdmin && ' An administrator can install it.'}
        </div>
        {isAdmin && (
          <Link to="/events/addon" className="btn btn-primary">
            {stopped ? 'Look at the add-on' : 'Install it'}
          </Link>
        )}
      </div>
    )
  }
  return (
    <>
      {!s.cassandra && (
        <Alert variant="warning">
          The add-on can’t reach the database. New events wait on this server’s disk, and searches don’t work until it is
          back.
        </Alert>
      )}
      {children}
    </>
  )
}

/** The value, once it has not changed for a moment. */
function useSettled<T>(value: T, ms = 400): T {
  const [settled, set] = useState(value)
  useEffect(() => {
    const t = setTimeout(() => set(value), ms)
    return () => clearTimeout(t)
  }, [value, ms])
  return settled
}

const localToIso = (v: string) => (v ? new Date(v).toISOString() : undefined)

export function EventsPage() {
  return (
    <>
      <SubPageHeader title="Events" help="events">
        What happened in the plant, as your connectors reported it. Newest first.
      </SubPageHeader>
      <WithAddon>
        <EventList />
      </WithAddon>
    </>
  )
}

function EventList() {
  const [streams, setStreams] = useState<string[]>([])
  const [hours, setHours] = useState(24)
  const [from, setFrom] = useState('')
  const [to, setTo] = useState('')
  const [source, setSource] = useState('')
  const [severity, setSeverity] = useState('')
  const [text, setText] = useState('')
  const [open, setOpen] = useState<EventRecord | null>(null)
  const typed = useSettled(JSON.stringify([source.trim(), severity, text.trim()]))
  const known = useQuery({ queryKey: ['event-streams'], queryFn: api.eventStreams, refetchInterval: 60_000 })

  const found = useInfiniteQuery({
    queryKey: ['events', streams, hours, from, to, typed],
    queryFn: ({ pageParam }) => {
      const [src, sev, words] = JSON.parse(typed) as string[]
      return api.events(
        {
          streams,
          from: hours ? new Date(Date.now() - hours * 3_600_000).toISOString() : localToIso(from),
          to: hours ? undefined : localToIso(to),
          sources: src ? [src] : undefined,
          severity_min: sev ? Number(sev) : undefined,
          text: words || undefined,
        },
        PAGE,
        pageParam,
      )
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (p) => p.next ?? undefined,
    placeholderData: keepPreviousData,
    enabled: hours > 0 || !!from,
    retry: false,
    // New events appear by themselves, until you look further back.
    refetchInterval: (q) => (hours && (q.state.data?.pages.length ?? 0) <= 1 ? 10_000 : false),
  })
  const events = found.data?.pages.flatMap((p) => p.events) ?? []
  const waiting = found.data?.pages[0]?.waiting ?? 0

  const download = () => {
    const a = document.createElement('a')
    a.href = URL.createObjectURL(new Blob([csv(events)], { type: 'text/csv' }))
    a.download = `kairox-events-${new Date().toISOString().slice(0, 10)}.csv`
    a.click()
    URL.revokeObjectURL(a.href)
  }

  return (
    <div className="kx-events">
      <Card className="kx-events-list">
        <Card.Header className="d-flex flex-wrap gap-2 align-items-center">
          <div style={{ width: 200 }}>
            <MultiCombobox
              values={streams}
              onChange={setStreams}
              options={(known.data ?? []).map((s) => s.name)}
              placeholder="All streams"
              ariaLabel="Streams"
            />
          </div>
          <Select
            size="sm"
            style={{ width: 150 }}
            value={hours}
            onChange={(e) => setHours(Number(e.target.value))}
            aria-label="Period"
          >
            {PERIODS.map((p) => (
              <option key={p.value} value={p.value}>
                {p.label}
              </option>
            ))}
          </Select>
          {hours === 0 && (
            <>
              <Form.Control
                size="sm"
                type="datetime-local"
                style={{ width: 190 }}
                value={from}
                max={to || undefined}
                onChange={(e) => setFrom(e.target.value)}
                aria-label="From"
              />
              <Form.Control
                size="sm"
                type="datetime-local"
                style={{ width: 190 }}
                value={to}
                min={from || undefined}
                onChange={(e) => setTo(e.target.value)}
                aria-label="To"
              />
            </>
          )}
          <InputGroup size="sm" style={{ width: 200 }}>
            <InputGroup.Text>
              <IconSearch size={14} />
            </InputGroup.Text>
            <Form.Control
              value={text}
              onChange={(e) => setText(e.target.value)}
              placeholder="Words in the message"
              aria-label="Words in the message"
            />
          </InputGroup>
          <Form.Control
            size="sm"
            style={{ width: 170 }}
            value={source}
            onChange={(e) => setSource(e.target.value)}
            placeholder="Source (full name)"
            aria-label="Source"
          />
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
          <Button
            size="sm"
            variant="outline-secondary"
            className="ms-auto"
            onClick={download}
            disabled={!events.length}
            title="The events in this list, not every event that matches"
          >
            <IconDownload size={16} className="me-1" />
            Download list
          </Button>
        </Card.Header>
        <Table responsive hover className="card-table table-vcenter mb-0 small">
          <thead>
            <tr>
              <th>Time</th>
              <th>Source</th>
              <th>Message</th>
              <th>Severity</th>
              <th>Category</th>
              <th>User</th>
              <th>Stream</th>
            </tr>
          </thead>
          <tbody>
            {found.isError && (
              <tr>
                <td colSpan={7} className="text-danger">
                  {errorText(found.error)}
                </td>
              </tr>
            )}
            {!found.isError && events.length === 0 && (
              <tr>
                <td colSpan={7} className="text-secondary">
                  {hours === 0 && !from
                    ? 'Choose a start time.'
                    : found.isPending
                      ? 'Searching…'
                      : found.hasNextPage
                        ? 'Nothing found so far.'
                        : 'No events for this filter.'}
                </td>
              </tr>
            )}
            {events.map((e) => (
              <tr
                key={`${e.stream}\n${e.time}\n${e.id}\n${e.source ?? ''}`}
                className={open === e ? 'table-active' : undefined}
                style={{ cursor: 'pointer' }}
                onClick={() => setOpen(e)}
              >
                <td className="text-nowrap kx-num">
                  <button type="button" className="kx-linklike" aria-label={`Details of ${e.message || e.id}`}>
                    {eventTime(e.time)}
                  </button>
                </td>
                <td className="font-monospace">{e.source}</td>
                <td>{e.message}</td>
                <td className="kx-num">{e.severity}</td>
                <td>{e.category}</td>
                <td>{e.user}</td>
                <td className="text-secondary">{e.stream}</td>
              </tr>
            ))}
          </tbody>
        </Table>
        <Card.Footer className="d-flex align-items-center gap-2 small text-secondary">
          <span>
            {events.length.toLocaleString()} shown
            {waiting > 0 && `, ${waiting.toLocaleString()} new ones wait for the database and can’t be found yet`}
          </span>
          {found.hasNextPage && (
            <Button
              size="sm"
              variant="outline-secondary"
              className="ms-auto"
              onClick={() => found.fetchNextPage()}
              disabled={found.isFetchingNextPage}
            >
              {found.isFetchingNextPage ? 'Searching…' : 'Search further back'}
            </Button>
          )}
        </Card.Footer>
      </Card>
      {open && <Details e={open} close={() => setOpen(null)} />}
    </div>
  )
}

function Details({ e, close }: { e: EventRecord; close: () => void }) {
  const rows: [string, ReactNode][] = [
    ['Time', eventTime(e.time)],
    ['Time as sent (UTC)', e.time],
    ['Source', e.source],
    ['Severity', e.severity],
    ['Category', e.category],
    ['Type', e.type],
    ['Value', e.value === undefined ? undefined : String(e.value)],
    ['User', e.user],
    ['Station', e.station],
    ['Stream', e.stream],
    ['Id', e.id],
    ['Received', e.received && eventTime(e.received)],
    ...Object.entries(e.attributes ?? {}).map(([k, v]): [string, ReactNode] => [
      k,
      typeof v === 'string' ? v : JSON.stringify(v),
    ]),
  ]
  return (
    <Card className="kx-events-detail" role="region" aria-label="Event details">
      <Card.Header className="d-flex align-items-start gap-2">
        <Card.Title className="mb-0 text-break">{e.message || e.type || 'Event'}</Card.Title>
        <button type="button" className="kx-icon-btn plain ms-auto" onClick={close} aria-label="Close details">
          <IconX size={16} />
        </button>
      </Card.Header>
      <Card.Body>
        <dl className="mb-0">
          {rows
            .filter(([, v]) => v !== undefined && v !== '')
            .map(([k, v], i) => (
              <div key={`${i} ${k}`} className="mb-2">
                <dt className="small text-secondary fw-normal">{k}</dt>
                <dd className="mb-0 text-break">{v}</dd>
              </div>
            ))}
        </dl>
      </Card.Body>
    </Card>
  )
}

// ---------------------------------------------------------------- streams

export function EventStreamsPage() {
  return (
    <>
      <SubPageHeader title="Streams" help="eventStreams">
        Each stream is a group of events, and has its own time to keep them.
      </SubPageHeader>
      <WithAddon>
        <StreamList />
      </WithAddon>
    </>
  )
}

function StreamList() {
  const { isAdmin } = useAuth()
  const streams = useQuery({ queryKey: ['event-streams'], queryFn: api.eventStreams, retry: false })
  const [edit, setEdit] = useState<EventStream | null>(null)
  return (
    <Card style={{ maxWidth: 720 }}>
      <Table responsive className="card-table table-vcenter mb-0">
        <thead>
          <tr>
            <th>Stream</th>
            <th>Events are kept</th>
            {isAdmin && <th className="w-1" />}
          </tr>
        </thead>
        <tbody>
          {streams.isError && (
            <tr>
              <td colSpan={3} className="text-danger">
                {errorText(streams.error)}
              </td>
            </tr>
          )}
          {streams.data?.length === 0 && (
            <tr>
              <td colSpan={3} className="text-secondary">
                No streams yet. A stream appears when a connector sends its first event.
              </td>
            </tr>
          )}
          {streams.data?.map((s) => (
            <tr key={s.name}>
              <td className="font-monospace">{s.name}</td>
              <td>{s.retention_days ? `${s.retention_days.toLocaleString()} days` : 'For ever'}</td>
              {isAdmin && (
                <td>
                  <Button size="sm" variant="outline-secondary" onClick={() => setEdit(s)}>
                    Change
                  </Button>
                </td>
              )}
            </tr>
          ))}
        </tbody>
      </Table>
      {edit && <KeepDialog stream={edit} close={() => setEdit(null)} />}
    </Card>
  )
}

function KeepDialog({ stream, close }: { stream: EventStream; close: () => void }) {
  const client = useQueryClient()
  const [days, setDays] = useState(stream.retention_days ? String(stream.retention_days) : '')
  const n = days ? Number(days) : null
  const shorter = n !== null && (stream.retention_days === null || n < stream.retention_days)
  const save = useMutation({
    mutationFn: () => api.keepEvents(stream.name, n),
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ['event-streams'] })
      close()
    },
  })
  return (
    <Modal show onHide={close} centered>
      <Form
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        <Modal.Header closeButton>
          <Modal.Title>How long to keep {stream.name}</Modal.Title>
        </Modal.Header>
        <Modal.Body>
          <Form.Group controlId="ev-days">
            <Form.Label>Days</Form.Label>
            <Form.Control
              type="number"
              min={1}
              max={36500}
              value={days}
              onChange={(e) => setDays(e.target.value)}
              placeholder="Leave empty to keep them for ever"
              autoFocus
            />
          </Form.Group>
          {shorter && (
            <Alert variant="warning" className="mt-3 mb-0">
              Events older than {n?.toLocaleString()} days will be deleted within an hour. This can’t be undone.
            </Alert>
          )}
          {save.isError && (
            <Alert variant="danger" className="mt-3 mb-0">
              {errorText(save.error)}
            </Alert>
          )}
        </Modal.Body>
        <Modal.Footer>
          <Button variant="outline-secondary" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" variant={shorter ? 'danger' : 'primary'} disabled={save.isPending}>
            {shorter ? 'Save and delete older events' : 'Save'}
          </Button>
        </Modal.Footer>
      </Form>
    </Modal>
  )
}

// ---------------------------------------------------------------- the add-on

interface AddonJob {
  kind: string
  finished_ms?: number | null
  ok?: boolean
  message: string
}

export function EventsAddonPage() {
  const client = useQueryClient()
  const [busy, setBusy] = useState(false)
  const addon = useAddon(busy ? 1500 : undefined)
  const c = addon.data?.container
  const s = addon.data?.status
  const job = c?.job as AddonJob | null | undefined
  const running = !!job && !job.finished_ms
  // Ask often while something is being installed, also when somebody else started it.
  if (busy !== running && !addon.isFetching && addon.data) setBusy(running)

  const [version, setVersion] = useState<string | null>(null)
  const [buffer, setBuffer] = useState<string | null>(null)
  const [removing, setRemoving] = useState(false)
  const shownVersion = version ?? (c?.version || 'latest')
  const shownBuffer = buffer ?? String(c?.buffer_mb ?? 2048)
  const started = {
    onSuccess: async () => {
      setVersion(null)
      setBuffer(null)
      setRemoving(false)
      await client.invalidateQueries({ queryKey: ['events-addon'] })
    },
  }
  const install = useMutation({ mutationFn: () => api.installEvents(shownVersion.trim(), Number(shownBuffer)), ...started })
  const remove = useMutation({ mutationFn: api.removeEvents, ...started })
  const working = running || install.isPending || remove.isPending

  if (addon.isError) return <Alert variant="danger">{errorText(addon.error)}</Alert>
  if (!addon.data) return null
  return (
    <>
      <SubPageHeader title="Add-on" help="eventsAddon">
        Saving events is optional. The add-on runs beside KairoX on this server and uses the same database.
      </SubPageHeader>
      <Card style={{ maxWidth: 620 }}>
        <Card.Header className="d-flex align-items-center gap-2">
          <Card.Title className="mb-0">KairoX Events</Card.Title>
          {s ? (
            <Badge bg={s.cassandra ? 'success' : 'warning'}>{s.cassandra ? 'Running' : 'Database not reachable'}</Badge>
          ) : (
            <Badge bg="secondary" text="dark">{c?.installed ? 'Not answering' : 'Not installed'}</Badge>
          )}
          {s && <span className="text-secondary small ms-auto">version {s.version}</span>}
        </Card.Header>
        <Card.Body>
          {s && s.waiting > 0 && (
            <p>{s.waiting.toLocaleString()} events wait on this server’s disk for the database.</p>
          )}
          {s?.problem && <Alert variant="warning">{s.problem}</Alert>}
          {addon.data.cannot_install && (
            <Alert variant={s ? 'info' : 'warning'}>
              KairoX can’t install or change the add-on from here: {addon.data.cannot_install}
            </Alert>
          )}
          {c && (
            <Form
              onSubmit={(e) => {
                e.preventDefault()
                install.mutate()
              }}
            >
              <Form.Group className="mb-3" controlId="ev-version">
                <HelpLabel topic="eventsVersion">Version</HelpLabel>
                <Form.Control
                  value={shownVersion}
                  onChange={(e) => setVersion(e.target.value)}
                  disabled={working}
                  required
                />
              </Form.Group>
              <Form.Group className="mb-3" controlId="ev-buffer">
                <HelpLabel topic="eventsBuffer">Disk space for new events (MB)</HelpLabel>
                <Form.Control
                  type="number"
                  min={16}
                  max={1048576}
                  value={shownBuffer}
                  onChange={(e) => setBuffer(e.target.value)}
                  disabled={working}
                  required
                />
              </Form.Group>
              <div className="d-flex gap-2">
                <Button type="submit" disabled={working}>
                  {c.installed && <IconRefresh size={16} className="me-1" />}
                  {c.installed ? 'Update or apply' : 'Install'}
                </Button>
                {c.installed && (
                  <Button variant="outline-danger" onClick={() => setRemoving(true)} disabled={working}>
                    Remove
                  </Button>
                )}
              </div>
              {c.installed && (
                <div className="form-hint mt-2">
                  This starts the add-on again. Senders get “try again later” for a few seconds.
                </div>
              )}
            </Form>
          )}
          {job && (
            <Alert className="mt-3 mb-0" variant={running ? 'info' : job.ok ? 'success' : 'danger'}>
              {running
                ? job.message || (job.kind === 'remove' ? 'Removing…' : 'Installing. The download can take a few minutes…')
                : job.message}
            </Alert>
          )}
          {(install.isError || remove.isError) && (
            <Alert className="mt-3 mb-0" variant="danger">
              {errorText(install.error ?? remove.error)}
            </Alert>
          )}
        </Card.Body>
      </Card>
      <Modal show={removing} onHide={() => setRemoving(false)} centered>
        <Modal.Header closeButton>
          <Modal.Title>Remove KairoX Events?</Modal.Title>
        </Modal.Header>
        <Modal.Body>
          <p>Connectors can’t save events on this server until you install it again. Saved events stay in the database.</p>
          {!!s?.waiting && (
            <Alert variant="warning" className="mb-0">
              {s.waiting.toLocaleString()} events are still on this server’s disk. They reach the database only after you
              install the add-on again.
            </Alert>
          )}
        </Modal.Body>
        <Modal.Footer>
          <Button variant="outline-secondary" onClick={() => setRemoving(false)}>
            Cancel
          </Button>
          <Button variant="danger" onClick={() => remove.mutate()} disabled={remove.isPending}>
            Remove
          </Button>
        </Modal.Footer>
      </Modal>
    </>
  )
}
