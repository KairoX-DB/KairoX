// Cluster section: one sub-page per part, each a single view (lists scroll inside their card).
//   /cluster          overview: members alive, leader, shard spread, routing counters
//   /cluster/nodes    every node with role, version, load and write-ahead log
//   /cluster/shards   which node owns each of the 4,096 shards
//   /cluster/sync     is every server caught up: alive, log backlog drained, storage reachable, clock agreeing
//   /cluster/shards   (Advanced) which node owns each of the 4,096 shards
//   /cluster/storage  (Advanced) the Cassandra cluster: snitch, datacenters, racks, copies, and advice
//   /cluster/settings (Advanced) the [cluster] settings, moved here from Settings

import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { type ReactNode, useMemo, useState } from 'react'
import { Alert, Badge, Button, Card, Form, Modal, Table } from 'react-bootstrap'
import { Link } from 'react-router'
import { ApiError, type ClusterMember, type ClusterView, type StorageView, api } from '../api/client.ts'
import { useAuth } from '../auth.tsx'
import { SubPageHeader } from '../components/SectionLayout.tsx'
import { SettingsPanel } from './Settings.tsx'
import { Select } from '../components/Select.tsx'
import { bytes } from '../jobs/util.ts'
import { palette, useThemeName } from '../theme.ts'

const errorText = (e: unknown) => (e instanceof ApiError ? e.errors.join('; ') || e.message : String(e))

const ROLE_TEXT: Record<string, string> = {
  all: 'All',
  ingest: 'Ingest',
  query: 'Query',
  coordinator: 'Coordinator',
}

const rate = (n: number) =>
  n >= 1e6 ? `${(n / 1e6).toFixed(1)} M/s` : n >= 1e3 ? `${(n / 1e3).toFixed(1)} k/s` : `${n.toFixed(n < 10 ? 1 : 0)}/s`
const count = (n: number) => n.toLocaleString()

/** `ms`: milliseconds since the server last heard from the node. */
function ago(ms: number) {
  const s = Math.max(0, Math.round(ms / 1000))
  if (s < 2) return 'now'
  if (s < 120) return `${s} s ago`
  if (s < 7200) return `${Math.round(s / 60)} min ago`
  return `${Math.round(s / 3600)} h ago`
}

/** Polls the cluster view every 5 s; admins only (it lists internal addresses). */
function useCluster() {
  const auth = useAuth()
  return useQuery({
    queryKey: ['cluster'],
    queryFn: api.cluster,
    enabled: auth.isAdmin,
    refetchInterval: 5000,
  })
}

/** Colours shard owners consistently on every sub-page. */
function useOwnerColors(view?: ClusterView) {
  const colors = palette(useThemeName()).series
  return useMemo(() => {
    const m = new Map<string, string>()
    view?.owners.forEach((o, i) => m.set(o, colors[i % colors.length]))
    return m
  }, [view, colors])
}

function Gate({ children }: { children: (v: ClusterView) => ReactNode }) {
  const auth = useAuth()
  const q = useCluster()
  if (!auth.status) return null
  if (!auth.isAdmin)
    return (
      <div className="kx-glass kx-panel kx-empty">
        <div className="fw-semibold" style={{ color: 'var(--kx-text)', fontSize: 16 }}>
          This page needs an administrator
        </div>
        {!auth.signedIn && (
          <Link to="/login" className="btn btn-primary mt-2">
            Sign in
          </Link>
        )}
      </div>
    )
  if (q.error) return <Alert variant="danger">{errorText(q.error)}</Alert>
  if (!q.data) return <div className="text-secondary">Loading…</div>
  return <>{children(q.data)}</>
}

function State({ m }: { m: ClusterMember }) {
  if (m.leaving) return <Badge bg="warning">Leaving</Badge>
  if (!m.alive) return <Badge bg="danger">Down</Badge>
  if (!m.stats.storage_ok) return <Badge bg="warning">Storage down</Badge>
  return <Badge bg="success">Up</Badge>
}

function Tile({ label, value, hint }: { label: string; value: ReactNode; hint?: ReactNode }) {
  return (
    <div className="kx-glass kx-panel">
      <div className="text-secondary small text-uppercase">{label}</div>
      <div className="kx-display kx-num" style={{ fontSize: 28, color: 'var(--kx-text)' }}>
        {value}
      </div>
      {hint && <div className="text-secondary small">{hint}</div>}
    </div>
  )
}

// ---------------------------------------------------------------- overview

export function ClusterOverview() {
  return (
    <>
      <SubPageHeader title="Cluster">The servers working as one, and how the data is shared between them.</SubPageHeader>
      <Gate>{(v) => <OverviewBody v={v} />}</Gate>
    </>
  )
}

function OverviewBody({ v }: { v: ClusterView }) {
  const colors = useOwnerColors(v)
  const alive = v.members.filter((m) => m.alive)
  const down = v.members.length - alive.length
  const ingest = alive.reduce((a, m) => a + m.stats.points_per_sec, 0)
  const backlog = alive.reduce((a, m) => a + m.stats.wal_backlog, 0)
  const c = v.counters
  return (
    <>
      {!v.enabled && (
        <Alert variant="info" className="flex-none">
          This server works alone and stores everything it receives. <Link to="/cluster/add">Start a cluster here</Link>{' '}
          and add servers to it, or <Link to="/cluster/join">join a cluster</Link> that already runs.
        </Alert>
      )}
      <div className="kx-sec-counts mb-3">
        <Tile label="Servers up" value={`${alive.length} / ${v.members.length}`} hint={down ? `${down} down` : 'all up'} />
        <Tile label="Leader" value={<span style={{ fontSize: 20 }}>{v.leader ?? 'none yet'}</span>} hint="runs roll-ups and schedules" />
        <Tile label="Ingest" value={rate(ingest)} hint="points, all servers" />
        <Tile label="Write-ahead backlog" value={count(backlog)} hint="records not yet in Cassandra" />
      </div>
      <Card>
        <Card.Header>
          <Card.Title>Shard spread</Card.Title>
        </Card.Header>
        <Card.Body>
          {v.owners.length === 0 ? (
            <div className="text-secondary">No server takes writes: every member has the query role.</div>
          ) : (
            <>
              <div className="kx-shard-bar mb-2" role="img" aria-label="Shards per server">
                {v.members
                  .filter((m) => m.shards > 0)
                  .map((m) => (
                    <div
                      key={m.id}
                      title={`${m.id}: ${m.shards} shards`}
                      style={{ flex: m.shards, background: colors.get(m.id) }}
                    />
                  ))}
              </div>
              <div className="d-flex flex-wrap gap-3 small">
                {v.members
                  .filter((m) => m.shards > 0)
                  .map((m) => (
                    <span key={m.id}>
                      <span className="kx-dot d-inline-block me-1" style={{ background: colors.get(m.id) }} />
                      {m.id} <span className="text-secondary kx-num">{((m.shards * 100) / v.virtual_shards).toFixed(1)}%</span>
                    </span>
                  ))}
              </div>
            </>
          )}
          {v.enabled && (
            <Table size="sm" className="mt-3 mb-0 kx-num">
              <tbody>
                <tr>
                  <td>Points sent to their owner</td>
                  <td className="text-end">{count(c.forwarded_points)}</td>
                  <td>Points received from other servers</td>
                  <td className="text-end">{count(c.received_points)}</td>
                </tr>
                <tr>
                  <td>Kept here while the owner was down</td>
                  <td className="text-end">{count(c.fallback_points)}</td>
                  <td>Refused cluster calls</td>
                  <td className="text-end">{count(c.rejected_calls)}</td>
                </tr>
              </tbody>
            </Table>
          )}
          <div className="text-secondary small mt-2">
            {v.enabled ? (
              <>
                Cluster <strong>{v.cluster_id}</strong>, seen from <strong>{v.node_id}</strong>. Writes for series another
                server owns are {v.forward_writes ? 'sent to that server' : 'stored here (forwarding is off)'}.
              </>
            ) : (
              <>A single server owns all {v.virtual_shards.toLocaleString()} shards.</>
            )}
          </div>
        </Card.Body>
      </Card>
    </>
  )
}

// ---------------------------------------------------------------- nodes

export function ClusterNodes() {
  return (
    <>
      <SubPageHeader title="Servers">Every server the cluster knows, as seen from this one.</SubPageHeader>
      <Gate>{(v) => <NodesBody v={v} />}</Gate>
    </>
  )
}

/** Role names in the words the Add a server stepper uses. */
const ROLE_PLAIN: Record<string, string> = {
  all: 'Full',
  ingest: 'Write-only',
  query: 'Read-only',
  coordinator: 'Coordinator',
}

type Change = { kind: 'role' | 'remove'; m: ClusterMember }

/** Remove a server or change its role, after a confirmation. */
function ChangeDialog({ change, onClose }: { change: Change | null; onClose: () => void }) {
  const qc = useQueryClient()
  const [role, setRole] = useState('all')
  const [done, setDone] = useState<string | null>(null)
  const run = useMutation({
    mutationFn: () =>
      change!.kind === 'remove' ? api.removeServer(change!.m.id) : api.changeRole(change!.m.id, role),
    onSuccess: (r) => {
      setDone(r.message)
      void qc.invalidateQueries({ queryKey: ['cluster'] })
    },
  })
  const close = () => {
    setDone(null)
    run.reset()
    onClose()
  }
  if (!change) return null
  const m = change.m
  return (
    <Modal show onHide={close} centered onEnter={() => setRole(m.role === 'all' ? 'ingest' : 'all')}>
      <Modal.Header closeButton>
        <Modal.Title>{change.kind === 'remove' ? `Remove ${m.id}` : `Change the role of ${m.id}`}</Modal.Title>
      </Modal.Header>
      <Modal.Body>
        {done ? (
          <Alert variant="success" className="mb-0">
            {done}
          </Alert>
        ) : change.kind === 'remove' ? (
          m.alive ? (
            <p className="mb-0">
              {m.id} writes what it still holds to storage, leaves the cluster and works alone again. Its share of the
              writes moves to the other servers within seconds. Data already stored stays where it is.
            </p>
          ) : (
            <p className="mb-0">
              {m.id} is down. It is taken off the list of servers. If it is started again later, it comes back by
              itself.
            </p>
          )
        ) : (
          <>
            <p>
              Now <strong>{ROLE_PLAIN[m.role] ?? m.role}</strong>. {m.id} restarts with the new role; its writes go to
              the other servers for those few seconds.
            </p>
            <Select value={role} onChange={(e) => setRole(e.target.value)} aria-label="New role">
              <option value="all">Full: stores data, takes writes and answers queries</option>
              <option value="ingest">Write-only: takes writes, no queries</option>
              <option value="query">Read-only: answers queries, no writes</option>
            </Select>
          </>
        )}
        {!!run.error && (
          <Alert variant="danger" className="mt-3 mb-0">
            {errorText(run.error)}
          </Alert>
        )}
      </Modal.Body>
      <Modal.Footer>
        {done ? (
          <Button onClick={close}>Done</Button>
        ) : (
          <>
            <Button variant="secondary" onClick={close} disabled={run.isPending}>
              Cancel
            </Button>
            <Button
              variant={change.kind === 'remove' ? 'danger' : 'primary'}
              onClick={() => run.mutate()}
              disabled={run.isPending || (change.kind === 'role' && role === m.role)}
            >
              {run.isPending ? 'Working…' : change.kind === 'remove' ? `Remove ${m.id}` : 'Change role'}
            </Button>
          </>
        )}
      </Modal.Footer>
    </Modal>
  )
}

function NodesBody({ v }: { v: ClusterView }) {
  const colors = useOwnerColors(v)
  const auth = useAuth()
  const [change, setChange] = useState<Change | null>(null)
  const manage = auth.isAdmin && v.enabled
  return (
    <Card>
      <ChangeDialog change={change} onClose={() => setChange(null)} />
      <div className="table-responsive">
        <Table hover className="card-table mb-0 kx-num">
          <thead>
            <tr>
              <th>Server</th>
              <th>State</th>
              <th>Role</th>
              <th className="text-end">Shards</th>
              <th className="text-end">Ingest</th>
              <th className="text-end">Queries</th>
              <th className="text-end">Log backlog</th>
              <th className="text-end">Log size</th>
              <th title="The server that keeps a copy of this server's unsaved writes, and records not yet copied">Log copy on</th>
              <th className="text-end" title="Copies of other servers' unsaved writes kept here">Copies held</th>
              <th className="text-end">Disk</th>
              <th>Version</th>
              <th>Last heard</th>
              {manage && <th className="kx-sticky-end" />}
            </tr>
          </thead>
          <tbody>
            {v.members.map((m) => (
              <tr key={m.id} className={m.alive ? undefined : 'text-secondary'}>
                <td>
                  <span className="kx-dot d-inline-block me-2" style={{ background: colors.get(m.id) ?? 'var(--kx-track)' }} />
                  <strong>{m.id}</strong>
                  {m.id === v.node_id && <span className="text-secondary"> (this server)</span>}
                  {m.stats.leader && (
                    <Badge bg="primary" className="ms-2">
                      Leader
                    </Badge>
                  )}
                  <div className="text-secondary small">{m.http || m.rpc}</div>
                </td>
                <td>
                  <State m={m} />
                </td>
                <td>{ROLE_PLAIN[m.role] ?? ROLE_TEXT[m.role] ?? m.role}</td>
                <td className="text-end">{count(m.shards)}</td>
                <td className="text-end">{rate(m.stats.points_per_sec)}</td>
                <td className="text-end">{rate(m.stats.queries_per_sec)}</td>
                <td className="text-end">{count(m.stats.wal_backlog)}</td>
                <td className="text-end">{bytes(m.stats.wal_bytes)}</td>
                <td>
                  {m.stats.wal_peer ? (
                    <>
                      {m.stats.wal_peer}
                      {(m.stats.wal_replication_lag ?? 0) > 0 && (
                        <span className="text-secondary small"> ({count(m.stats.wal_replication_lag ?? 0)} behind)</span>
                      )}
                    </>
                  ) : (
                    <span className="text-secondary">none</span>
                  )}
                </td>
                <td className="text-end">{bytes(m.stats.wal_copies_bytes ?? 0)}</td>
                <td className="text-end">
                  <DiskUse used={m.stats.disk_used ?? 0} total={m.stats.disk_total ?? 0} />
                </td>
                <td>{m.version}</td>
                <td>{m.id === v.node_id ? 'now' : ago(m.last_seen_ms)}</td>
                {manage && (
                  <td className="text-end text-nowrap kx-sticky-end">
                    {m.alive && (
                      <Button size="sm" variant="secondary" className="me-1" onClick={() => setChange({ kind: 'role', m })}>
                        Role
                      </Button>
                    )}
                    {m.id !== v.node_id && (
                      <Button size="sm" variant="outline-danger" onClick={() => setChange({ kind: 'remove', m })}>
                        Remove
                      </Button>
                    )}
                  </td>
                )}
              </tr>
            ))}
          </tbody>
        </Table>
      </div>
    </Card>
  )
}

// ---------------------------------------------------------------- shards

const SIDE = 64

export function ClusterShards() {
  return (
    <>
      <SubPageHeader title="Shards">
        Every series belongs to one of 4,096 shards; each shard belongs to one server, which keeps its write-ahead log.
      </SubPageHeader>
      <Gate>{(v) => <ShardsBody v={v} />}</Gate>
    </>
  )
}

function ShardsBody({ v }: { v: ClusterView }) {
  const colors = useOwnerColors(v)
  const [hover, setHover] = useState<number | null>(null)
  // One path per owner keeps 4,096 cells cheap to draw.
  const paths = useMemo(() => {
    const d = v.owners.map(() => [] as string[])
    v.shards.forEach((o, i) => d[o]?.push(`M${i % SIDE} ${Math.floor(i / SIDE)}h1v1h-1z`))
    return d.map((p) => p.join(''))
  }, [v])
  const owner = hover != null && v.shards.length ? v.owners[v.shards[hover]] : null
  return (
    <Card>
      <Card.Body className="kx-shard-body">
        {v.shards.length === 0 ? (
          <div className="text-secondary">No server takes writes: every member has the query role.</div>
        ) : (
          <svg
            className="kx-shard-grid"
            viewBox={`0 0 ${SIDE} ${SIDE}`}
            shapeRendering="crispEdges"
            role="img"
            aria-label="Shard owners"
            onMouseLeave={() => setHover(null)}
            onMouseMove={(e) => {
              const r = e.currentTarget.getBoundingClientRect()
              const x = Math.floor(((e.clientX - r.left) / r.width) * SIDE)
              const y = Math.floor(((e.clientY - r.top) / r.height) * SIDE)
              setHover(x >= 0 && x < SIDE && y >= 0 && y < SIDE ? y * SIDE + x : null)
            }}
          >
            {paths.map((d, i) => (
              <path key={v.owners[i]} d={d} fill={colors.get(v.owners[i])} />
            ))}
            {hover != null && (
              <rect x={hover % SIDE} y={Math.floor(hover / SIDE)} width={1} height={1} fill="none" stroke="var(--kx-text)" strokeWidth={0.2} />
            )}
          </svg>
        )}
        <div className="kx-shard-legend">
          <div className="text-secondary small text-uppercase mb-1">Shard</div>
          <div className="h3 kx-num mb-0">{hover ?? '–'}</div>
          <div className="mb-3">{owner ?? <span className="text-secondary">Point at a cell</span>}</div>
          {v.members
            .filter((m) => m.shards > 0)
            .map((m) => (
              <div key={m.id} className="small mb-1">
                <span className="kx-dot d-inline-block me-1" style={{ background: colors.get(m.id) }} />
                {m.id} <span className="text-secondary kx-num">{m.shards}</span>
              </div>
            ))}
          <div className="text-secondary small mt-3">
            When a server joins or stops, only the shards it gains or loses move. Points for a stopped server's shards go
            to the others until it is back.
          </div>
        </div>
      </Card.Body>
    </Card>
  )
}

// ---------------------------------------------------------------- disk

function DiskUse({ used, total }: { used: number; total: number }) {
  if (!total) return <span className="text-secondary">–</span>
  const pct = (used * 100) / total
  const color = pct >= 90 ? 'var(--kx-danger, #d63939)' : pct >= 80 ? 'var(--kx-warning, #f59f00)' : undefined
  return (
    <span style={{ color }} title={`${bytes(used)} of ${bytes(total)}`}>
      {pct.toFixed(0)}%
    </span>
  )
}

// ---------------------------------------------------------------- storage

const LEVEL: Record<string, string> = { error: 'danger', warning: 'warning', info: 'info' }

export function ClusterStorage() {
  const auth = useAuth()
  const q = useQuery({
    queryKey: ['cluster-storage'],
    queryFn: api.clusterStorage,
    enabled: auth.isAdmin,
    refetchInterval: 15000,
  })
  return (
    <>
      <SubPageHeader title="Storage">
        The Cassandra cluster under KairoX: snitch, datacenters, racks and how many copies of the data it keeps.
      </SubPageHeader>
      <Gate>{() => (q.error ? <Alert variant="danger">{errorText(q.error)}</Alert> : q.data ? <StorageBody s={q.data} /> : <div className="text-secondary">Loading…</div>)}</Gate>
    </>
  )
}

/** Copies kept of every point: usable space and what the cluster survives. */
function CopiesDialog({ show, onClose, servers, now }: { show: boolean; onClose: () => void; servers: number; now: number }) {
  const qc = useQueryClient()
  const [copies, setCopies] = useState(now || 3)
  const [done, setDone] = useState<string | null>(null)
  const run = useMutation({
    mutationFn: () => api.setCopies(copies),
    onSuccess: (r) => {
      setDone(r.message)
      void qc.invalidateQueries({ queryKey: ['cluster-storage'] })
    },
  })
  const close = () => {
    setDone(null)
    run.reset()
    onClose()
  }
  const options = [
    { n: 1, title: '1 copy', text: 'All the disk space is usable. A storage server that fails takes its part of the data with it.' },
    { n: 2, title: '2 copies', text: 'Half the space. One server can fail without losing data; writes wait until it is back.' },
    { n: 3, title: '3 copies (high availability)', text: 'A third of the space. One server can fail and everything keeps working.' },
  ]
  return (
    <Modal show={show} onHide={close} centered onEnter={() => setCopies(now || 3)}>
      <Modal.Header closeButton>
        <Modal.Title>Copies of every point</Modal.Title>
      </Modal.Header>
      <Modal.Body>
        {done ? (
          <Alert variant="success" className="mb-0">
            {done}
          </Alert>
        ) : (
          <>
            <p className="mb-2">
              {servers} storage server{servers === 1 ? '' : 's'}. More copies survive more failures; fewer copies leave
              more space.
            </p>
            {options.map((o) => (
              <Form.Check
                key={o.n}
                type="radio"
                id={`copies-${o.n}`}
                name="copies"
                className="mb-2"
                disabled={o.n > servers}
                checked={copies === o.n}
                onChange={() => setCopies(o.n)}
                label={
                  <span>
                    <strong>{o.title}</strong>
                    {o.n === now && <span className="text-secondary"> (now)</span>}
                    <span className="d-block small text-secondary">
                      {o.n > servers ? `Needs ${o.n} storage servers.` : o.text}
                    </span>
                  </span>
                }
              />
            ))}
            {copies !== now && (
              <div className="small text-secondary">
                Afterwards every server {copies > now ? 'copies' : 'drops'} the data to match. That runs in the background
                and can take a while with a lot of data.
              </div>
            )}
          </>
        )}
        {!!run.error && (
          <Alert variant="danger" className="mt-3 mb-0">
            {errorText(run.error)}
          </Alert>
        )}
      </Modal.Body>
      <Modal.Footer>
        {done ? (
          <Button onClick={close}>Done</Button>
        ) : (
          <>
            <Button variant="secondary" onClick={close} disabled={run.isPending}>
              Cancel
            </Button>
            <Button onClick={() => run.mutate()} disabled={run.isPending || copies === now}>
              {run.isPending ? 'Changing…' : 'Change'}
            </Button>
          </>
        )}
      </Modal.Footer>
    </Modal>
  )
}

/** Data moving between storage servers, and the helper's running job. */
function StorageActivity() {
  const auth = useAuth()
  const q = useQuery({
    queryKey: ['storage-control'],
    queryFn: api.storageControl,
    enabled: auth.isAdmin,
    refetchInterval: 5000,
  })
  const s = q.data?.status
  if (!s) return null
  const st = s.streams
  const moving = st.receive_total + st.send_total
  const moved = st.received + st.sent
  const busy = s.nodes.filter((n) => n.state !== 'UN')
  const job = s.job
  if (!moving && !busy.length && !(job && job.finished_ms == null) && !(job && job.ok === false)) return null
  return (
    <div className="kx-glass kx-panel d-flex flex-column gap-1">
      {busy.map((n) => (
        <div key={n.address}>
          Storage server <strong>{n.address}</strong> is {STORAGE_STATE[n.state] ?? n.state}
          {n.state === 'UJ' && moving > 0 && ` (copying its share: ${Math.round((moved / moving) * 100)}%)`}
        </div>
      ))}
      {job && job.finished_ms == null && (
        <div>
          {job.kind === 'repair' ? 'Copying data to match the number of copies' : job.kind === 'cleanup' ? 'Dropping extra copies' : job.kind}{' '}
          on this server, since {new Date(job.started_ms).toLocaleTimeString()}…
        </div>
      )}
      {job && job.ok === false && <div className="text-danger">The last {job.kind} failed: {job.message}</div>}
    </div>
  )
}

const STORAGE_STATE: Record<string, string> = { UJ: 'joining', UL: 'leaving', UM: 'moving', DN: 'down', DJ: 'down', DL: 'down' }

function StorageBody({ s }: { s: StorageView }) {
  const t = s.topology
  const isAdmin = useAuth().isAdmin
  const [copiesOpen, setCopiesOpen] = useState(false)
  const dcs = useMemo(() => {
    const m = new Map<string, { nodes: number; racks: Set<string>; down: number }>()
    for (const n of t?.nodes ?? []) {
      const dc = n.datacenter ?? '?'
      const e = m.get(dc) ?? { nodes: 0, racks: new Set<string>(), down: 0 }
      e.nodes++
      e.racks.add(n.rack ?? '?')
      if (!n.connected) e.down++
      m.set(dc, e)
    }
    return [...m.entries()]
  }, [t])
  const data = t?.keyspaces[0]
  return (
    <div className="d-flex flex-column gap-3" style={{ minHeight: 0, flex: 1 }}>
      {s.advice.length > 0 && (
        <div className="kx-glass kx-panel" style={{ maxHeight: 180, overflowY: 'auto' }}>
          {s.advice.map((a) => (
            <div key={a.text} className="d-flex gap-2 align-items-start mb-2">
              <Badge bg={LEVEL[a.level] ?? 'secondary'} className="text-uppercase">
                {a.level}
              </Badge>
              <div>
                <div style={{ color: 'var(--kx-text)' }}>{a.text}</div>
                {a.action && <code className="small">{a.action}</code>}
              </div>
            </div>
          ))}
        </div>
      )}
      <StorageActivity />
      {!t ? (
        <div className="kx-glass kx-panel kx-empty">This server stores data in memory; there is no storage cluster to show.</div>
      ) : (
        <>
          <CopiesDialog
            show={copiesOpen}
            onClose={() => setCopiesOpen(false)}
            servers={t.nodes.filter((n) => n.datacenter === t.write_datacenter).length}
            now={data?.replication[t.write_datacenter] ?? 0}
          />
          <div className="kx-grid-4" style={{ display: 'grid', gridTemplateColumns: 'repeat(4, minmax(0, 1fr))', gap: 12 }}>
            <Tile label="Snitch" value={<span className="d-block text-truncate" style={{ fontSize: 16 }} title={t.snitch ?? undefined}>{t.snitch ?? 'unknown'}</span>} hint={t.version ? `Cassandra ${t.version}` : undefined} />
            <Tile label="Nodes" value={t.nodes.length} hint={`${dcs.length} datacenter${dcs.length === 1 ? '' : 's'}`} />
            <Tile
              label="Copies of every point"
              value={
                <span className="d-flex align-items-baseline gap-2">
                  {data ? Object.values(data.replication).join(' + ') || '–' : '–'}
                  {isAdmin && data && (
                    <Button size="sm" variant="link" className="p-0" onClick={() => setCopiesOpen(true)}>
                      Change
                    </Button>
                  )}
                </span>
              }
              hint={data ? `${data.strategy}` : undefined}
            />
            <Tile label="KairoX uses" value={<span className="d-block text-truncate" style={{ fontSize: 16 }}>{t.write_datacenter}</span>} hint={`reads: ${t.read_datacenter}, ${t.read_consistency}`} />
          </div>
          <div className="d-flex gap-3" style={{ minHeight: 0, flex: 1 }}>
            <Card style={{ flex: 1, minHeight: 0 }}>
              <Card.Header>Datacenters and copies</Card.Header>
              <div className="table-responsive" style={{ overflowY: 'auto' }}>
                <Table className="card-table mb-0 kx-num">
                  <thead>
                    <tr>
                      <th>Datacenter</th>
                      <th className="text-end">Nodes</th>
                      <th className="text-end">Racks</th>
                      {t.keyspaces.map((k) => (
                        <th key={k.name} className="text-end">
                          {k.name}
                        </th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {dcs.map(([dc, e]) => (
                      <tr key={dc}>
                        <td>
                          <strong>{dc}</strong>
                          {dc === t.write_datacenter && <span className="text-secondary"> (KairoX)</span>}
                        </td>
                        <td className="text-end">
                          {e.nodes}
                          {e.down > 0 && <span className="text-danger"> ({e.down} down)</span>}
                        </td>
                        <td className="text-end">{e.racks.size}</td>
                        {t.keyspaces.map((k) => (
                          <td key={k.name} className="text-end">
                            {k.replication[dc] ?? 0}
                          </td>
                        ))}
                      </tr>
                    ))}
                  </tbody>
                </Table>
              </div>
            </Card>
            <Card style={{ flex: 1.4, minHeight: 0 }}>
              <Card.Header>Nodes</Card.Header>
              <div className="table-responsive" style={{ overflowY: 'auto' }}>
                <Table hover className="card-table mb-0 kx-num">
                  <thead>
                    <tr>
                      <th>Address</th>
                      <th>Datacenter</th>
                      <th>Rack</th>
                      <th>Connection</th>
                    </tr>
                  </thead>
                  <tbody>
                    {t.nodes.map((n) => (
                      <tr key={n.host_id || n.address}>
                        <td>{n.address}</td>
                        <td>{n.datacenter ?? '?'}</td>
                        <td>{n.rack ?? '?'}</td>
                        <td>{n.connected ? <Badge bg="success">Connected</Badge> : <Badge bg="danger">No connection</Badge>}</td>
                      </tr>
                    ))}
                  </tbody>
                </Table>
              </div>
            </Card>
          </div>
        </>
      )}
    </div>
  )
}

// ---------------------------------------------------------------- sync

/** A clock this far from this server's gets a warning. */
const CLOCK_WARN_MS = 1000

type SyncState = { ok: boolean; text: string }

function syncOf(m: ClusterMember): SyncState[] {
  const off = m.clock_offset_ms
  return [
    m.alive ? { ok: true, text: 'Connected' } : { ok: false, text: `Not heard for ${ago(m.last_seen_ms)}` },
    m.stats.storage_ok ? { ok: true, text: 'Storage reachable' } : { ok: false, text: 'Cannot reach storage' },
    m.stats.wal_backlog === 0
      ? { ok: true, text: 'Everything written to storage' }
      : { ok: false, text: `${count(m.stats.wal_backlog)} records waiting (${bytes(m.stats.wal_bytes)})` },
    off == null
      ? { ok: true, text: 'Clock not measured yet' }
      : Math.abs(off) < CLOCK_WARN_MS
        ? { ok: true, text: `Clock within ${Math.max(1, Math.abs(off))} ms` }
        : { ok: false, text: `Clock ${off > 0 ? 'ahead' : 'behind'} by ${(Math.abs(off) / 1000).toFixed(1)} s` },
  ]
}

export function ClusterSync() {
  return (
    <>
      <SubPageHeader title="Sync">
        Whether every server is caught up: connected, its incoming data all written to storage, and its clock agreeing
        with this server.
      </SubPageHeader>
      <Gate>{(v) => <SyncBody v={v} />}</Gate>
    </>
  )
}

function SyncBody({ v }: { v: ClusterView }) {
  const rows = v.members.map((m) => ({ m, checks: syncOf(m) }))
  const behind = rows.filter((r) => r.checks.some((c) => !c.ok))
  return (
    <div className="d-flex flex-column gap-3" style={{ minHeight: 0, flex: 1 }}>
      <div className="kx-sec-counts">
        <Tile
          label="In sync"
          value={`${rows.length - behind.length} / ${rows.length}`}
          hint={behind.length ? `${behind.length} catching up or down` : 'every server is caught up'}
        />
        <Tile
          label="Waiting to be stored"
          value={count(rows.reduce((a, r) => a + (r.m.alive ? r.m.stats.wal_backlog : 0), 0))}
          hint="records, all servers"
        />
        <Tile
          label="Largest clock difference"
          value={(() => {
            const o = rows.map((r) => Math.abs(r.m.clock_offset_ms ?? 0))
            const max = Math.max(0, ...o)
            return max < 1000 ? `${max} ms` : `${(max / 1000).toFixed(1)} s`
          })()}
          hint={`warning past ${CLOCK_WARN_MS / 1000} s`}
        />
      </div>
      <Card style={{ minHeight: 0, flex: 1 }}>
        <div className="table-responsive" style={{ overflowY: 'auto' }}>
          <Table className="card-table mb-0 kx-num">
            <thead>
              <tr>
                <th>Server</th>
                <th>State</th>
                <th>Connection</th>
                <th>Storage</th>
                <th>Write-ahead log</th>
                <th>Clock</th>
              </tr>
            </thead>
            <tbody>
              {rows.map(({ m, checks }) => {
                const ok = checks.every((c) => c.ok)
                return (
                  <tr key={m.id}>
                    <td>
                      <strong>{m.id}</strong>
                      {m.id === v.node_id && <span className="text-secondary"> (this server)</span>}
                      <div className="text-secondary small">{m.http || m.rpc}</div>
                    </td>
                    <td>
                      <Badge bg={ok ? 'success' : m.alive ? 'warning' : 'danger'}>
                        {ok ? 'In sync' : m.alive ? 'Catching up' : 'Down'}
                      </Badge>
                    </td>
                    {checks.map((c) => (
                      <td key={c.text} className={c.ok ? 'text-secondary' : undefined} style={c.ok ? undefined : { color: 'var(--kx-warn)' }}>
                        {c.text}
                      </td>
                    ))}
                  </tr>
                )
              })}
            </tbody>
          </Table>
        </div>
      </Card>
      <div className="text-secondary small flex-none">
        Clocks are compared on the messages servers already exchange. KairoX stores every time in UTC, so time zones
        never matter; keep time sync (NTP) on for every server.
      </div>
    </div>
  )
}

// ---------------------------------------------------------------- settings

export function ClusterSettings() {
  return <SettingsPanel section="cluster" title="Cluster settings" />
}
