// Adding servers to a cluster, from both ends:
//   /cluster/add    on a server in the cluster: the Add a server stepper (key, find, role, join and catch up);
//                   on a server that works alone: start a cluster here, or join one
//   /cluster/join   on a new server: choose a cluster found on the network, type its join key and join
//
// No server joins without the one-time key a cluster member issues.

import { IconCheck, IconCircleDashed, IconLoader2, IconSearch, IconServer2, IconX } from '@tabler/icons-react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { type ReactNode, useEffect, useState } from 'react'
import { Alert, Button, Card, Form } from 'react-bootstrap'
import { Link } from 'react-router'
import { ApiError, type ClusterView, type HelperStatus, type JoinCandidate, type NearbyCluster, api } from '../api/client.ts'
import { useAuth } from '../auth.tsx'
import { SubPageHeader } from '../components/SectionLayout.tsx'
import { bytes } from '../jobs/util.ts'

const errorText = (e: unknown) => (e instanceof ApiError ? e.errors.join('; ') || e.message : String(e))

const ROLES = [
  { id: 'all', title: 'Full', text: 'Stores data, takes writes and answers queries. Three Full servers give high availability.' },
  { id: 'ingest', title: 'Write-only', text: 'Takes writes from collectors and stores them. For heavy ingest.' },
  { id: 'query', title: 'Read-only', text: 'Answers queries and the web UI, kept off the write path. For dashboards and reports.' },
  { id: 'storage', title: 'Storage only', text: 'Only adds disk space. Comes with joining each server’s own Cassandra.', disabled: true },
]

function useClusterView() {
  return useQuery({ queryKey: ['cluster'], queryFn: api.cluster, refetchInterval: 2000 })
}

/** Wait for this server to answer again after a restart, then reload the page. */
function useReloadAfterRestart(on: boolean, to: string) {
  useEffect(() => {
    if (!on) return
    let gone = false
    const t = window.setInterval(async () => {
      try {
        const r = await fetch('/api/v1/version', { cache: 'no-store' })
        if (r.ok && gone) window.location.assign(to)
        if (!r.ok) gone = true
      } catch {
        gone = true
      }
    }, 1500)
    // A fast restart may never be seen as down: reload after 20 s anyway.
    const late = window.setTimeout(() => window.location.assign(to), 20000)
    return () => {
      window.clearInterval(t)
      window.clearTimeout(late)
    }
  }, [on, to])
}

function Steps({ at, names }: { at: number; names: string[] }) {
  return (
    <div className="kx-wiz" role="list">
      {names.map((n, i) => (
        <div key={n} role="listitem" className={`kx-wiz-step ${i < at ? 'done' : i === at ? 'now' : ''}`}>
          <span className="kx-wiz-dot">{i < at ? <IconCheck size={14} /> : i + 1}</span>
          {n}
        </div>
      ))}
    </div>
  )
}

// ---------------------------------------------------------------- add a server

export function AddServerPage() {
  const auth = useAuth()
  const view = useClusterView()
  if (!auth.isAdmin) return <div className="text-secondary p-3">Adding servers needs an administrator.</div>
  return (
    <>
      <SubPageHeader title="Add a server" help="clusterAdd">
        Bring another KairoX server into this cluster. It needs the one-time key below; nothing joins without it.
      </SubPageHeader>
      {/* While this server restarts into its new cluster the last answer stays on screen. */}
      {!view.data ? (
        view.error ? (
          <Alert variant="danger">{errorText(view.error)}</Alert>
        ) : (
          <div className="text-secondary">Loading…</div>
        )
      ) : view.data.enabled ? (
        <AddStepper v={view.data} />
      ) : (
        <StartHere />
      )}
    </>
  )
}

/** A server that works alone: become the cluster's first member, or join another. */
function StartHere() {
  const [restarting, setRestarting] = useState(false)
  const suggested = useQuery({ queryKey: ['cluster-start-address'], queryFn: api.clusterStartAddress })
  const [address, setAddress] = useState<string | null>(null)
  const rpc = address ?? suggested.data?.rpc ?? ''
  const [typedName, setTypedName] = useState<string | null>(null)
  const name = typedName ?? suggested.data?.name ?? ''
  const start = useMutation({
    mutationFn: () => api.clusterStart({ rpc: rpc.trim() || undefined, name: name.trim() || undefined }),
    onSuccess: () => setRestarting(true),
  })
  useReloadAfterRestart(restarting, '/cluster/add')
  return (
    <div className="kx-join-choices">
      <Card>
        <Card.Body>
          <Card.Title>Start a cluster here</Card.Title>
          <p className="text-secondary">
            This server becomes the cluster’s first member and keeps its data and settings. It restarts once, which
            takes a few seconds. Then you can add servers to it.
          </p>
          <Form.Group className="mb-3" controlId="kx-start-name">
            <Form.Label>Cluster name</Form.Label>
            <Form.Control
              value={name}
              onChange={(e) => setTypedName(e.target.value)}
              placeholder="Boiler house"
              maxLength={64}
              disabled={restarting || start.isPending}
            />
            <Form.Text>
              New servers see this name when they look for a cluster to join. Give each cluster on your network its own.
            </Form.Text>
          </Form.Group>
          <Form.Group className="mb-3" controlId="kx-start-rpc">
            <Form.Label>Address the other servers use to reach this one</Form.Label>
            <Form.Control
              value={rpc}
              onChange={(e) => setAddress(e.target.value)}
              placeholder="10.0.0.5:8091"
              disabled={restarting || start.isPending}
            />
            <Form.Text>
              {suggested.data?.source === 'configured'
                ? 'From Settings → Cluster → Cluster address for others.'
                : 'Found automatically. If this server has more than one network, check it is the one the other servers are on.'}
            </Form.Text>
          </Form.Group>
          {start.error && <Alert variant="danger">{errorText(start.error)}</Alert>}
          {restarting ? (
            <div>
              <IconLoader2 className="kx-spin me-2" size={18} />
              Restarting as a cluster…
            </div>
          ) : (
            <Button onClick={() => start.mutate()} disabled={start.isPending}>
              {start.isPending ? 'Starting…' : 'Start a cluster here'}
            </Button>
          )}
        </Card.Body>
      </Card>
      <Card>
        <Card.Body>
          <Card.Title>Join a cluster</Card.Title>
          <p className="text-secondary">
            There is already a cluster: choose it from the clusters on your network, and type the join key from Add a
            server on one of its servers.
          </p>
          <Link to="/cluster/join" className="btn btn-secondary">
            Join a cluster
          </Link>
        </Card.Body>
      </Card>
    </div>
  )
}

function useCountdown(until?: number) {
  const [now, setNow] = useState(Date.now())
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 1000)
    return () => window.clearInterval(t)
  }, [])
  if (!until) return ''
  const s = Math.max(0, Math.round((until - now) / 1000))
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`
}

function AddStepper({ v }: { v: ClusterView }) {
  const qc = useQueryClient()
  const [step, setStep] = useState(0)
  const [picked, setPicked] = useState<JoinCandidate | null>(null)
  const [role, setRole] = useState('all')
  const [added, setAdded] = useState<string | null>(null)
  const [storageJoins, setStorageJoins] = useState(false)
  const key = useQuery({
    queryKey: ['join-key'],
    queryFn: async () => {
      try {
        return await api.joinKey()
      } catch (e) {
        if (e instanceof ApiError && e.status === 404) return api.newJoinKey()
        throw e
      }
    },
    staleTime: Infinity,
  })
  const fresh = useMutation({ mutationFn: api.newJoinKey, onSuccess: (k) => qc.setQueryData(['join-key'], k) })
  const left = useCountdown(key.data?.expires_ms)
  const expired = !!key.data && key.data.expires_ms <= Date.now()
  const add = useMutation({
    mutationFn: () => api.addServer(picked!.address, role),
    onSuccess: (r) => {
      setAdded(r.node_id)
      setStorageJoins(r.storage_joins)
      qc.removeQueries({ queryKey: ['join-key'] })
    },
  })

  // A server that chose this cluster and typed the key joins without the steps below.
  const [known, setKnown] = useState(() => v.members.map((m) => m.id))
  const newcomer = added ? undefined : v.members.find((m) => m.alive && !known.includes(m.id))
  const another = () => {
    setKnown(v.members.map((m) => m.id))
    setPicked(null)
    setStep(0)
    fresh.mutate()
  }

  const names = ['Key', 'Find', 'Role', 'Join']
  if (newcomer)
    return (
      <Card className="kx-join-card">
        <Card.Body className="kx-join-body">
          <Alert variant="success" className="d-flex align-items-center gap-2">
            <IconCheck size={18} />
            <span>
              <strong>{newcomer.id}</strong> joined the cluster. Watch it on the <Link to="/cluster/sync">Sync</Link>{' '}
              page, and its share of the stored data under <Link to="/cluster/storage">Storage</Link>.
            </span>
          </Alert>
          <Button className="align-self-start" onClick={another}>
            Add another server
          </Button>
        </Card.Body>
      </Card>
    )
  return (
    <Card className="kx-join-card">
      <Card.Header>
        <Steps at={added ? 4 : step} names={names} />
      </Card.Header>
      <Card.Body className="kx-join-body">
        {step === 0 && (
          <>
            <p>
              On the new server, install KairoX, sign in and open <strong>Cluster → Join a cluster</strong>. Choose{' '}
              <strong>{v.cluster_id}</strong> there and type this key:
            </p>
            {key.error && <Alert variant="danger">{errorText(key.error)}</Alert>}
            <div className="kx-join-key kx-num" aria-label="Join key">
              {key.data && !expired ? key.data.key : '––––-––––'}
            </div>
            <div className="text-secondary mb-3">
              {expired ? 'This key has expired.' : key.data ? `Works for one server, for ${left} more.` : 'Making a key…'}{' '}
              <Button variant="link" size="sm" className="px-0" onClick={() => fresh.mutate()} disabled={fresh.isPending}>
                New key
              </Button>
            </div>
            <div className="text-secondary mb-3">
              <IconLoader2 size={16} className="kx-spin me-2" />
              This page tells you when the server has joined.
            </div>
            <Button
              variant="secondary"
              className="align-self-start"
              onClick={() => setStep(1)}
              disabled={!key.data || expired}
            >
              The new server says “Waiting to be added”: find it
            </Button>
          </>
        )}
        {step === 1 && (
          <FindStep
            picked={picked}
            onPick={setPicked}
            onBack={() => setStep(0)}
            onNext={() => setStep(2)}
            taken={v.members.filter((m) => m.alive).map((m) => m.http)}
          />
        )}
        {step === 2 && picked && (
          <>
            <p>
              What should <strong>{picked.name}</strong> do in the cluster?
            </p>
            <div className="kx-role-grid mb-3" role="radiogroup">
              {ROLES.map((r) => (
                <button
                  key={r.id}
                  type="button"
                  role="radio"
                  aria-checked={role === r.id}
                  disabled={r.disabled}
                  className={`kx-role ${role === r.id ? 'active' : ''}`}
                  onClick={() => setRole(r.id)}
                >
                  <strong>{r.title}</strong>
                  <span className="text-secondary small">{r.text}</span>
                </button>
              ))}
            </div>
            <div className="d-flex gap-2">
              <Button variant="secondary" onClick={() => setStep(1)}>
                Back
              </Button>
              <Button onClick={() => setStep(3)}>Next</Button>
            </div>
          </>
        )}
        {step === 3 && picked && (
          <JoinStep
            picked={picked}
            role={role}
            added={added}
            storageJoins={storageJoins}
            pending={add.isPending}
            error={add.error}
            onJoin={() => add.mutate()}
            onBack={() => setStep(2)}
            v={v}
          />
        )}
      </Card.Body>
    </Card>
  )
}

function FindStep({
  picked,
  onPick,
  onBack,
  onNext,
  taken,
}: {
  picked: JoinCandidate | null
  onPick: (c: JoinCandidate | null) => void
  onBack: () => void
  onNext: () => void
  taken: string[]
}) {
  const [address, setAddress] = useState('')
  const [typed, setTyped] = useState<JoinCandidate[]>([])
  const scan = useQuery({ queryKey: ['join-find'], queryFn: () => api.findServers(), refetchInterval: 6000 })
  const ask = useMutation({
    mutationFn: () => api.findServers(address.trim()),
    onSuccess: (r) => {
      setTyped((t) => [...t.filter((c) => !r.servers.some((s) => s.address === c.address)), ...r.servers])
      if (r.servers[0]) onPick(r.servers[0])
    },
  })
  const all = [...(scan.data?.servers ?? []), ...typed].filter(
    (c, i, a) => a.findIndex((x) => x.address === c.address) === i && !taken.includes(c.address),
  )
  return (
    <div className="d-flex flex-column gap-3" style={{ minHeight: 0, flex: 1 }}>
      <div className="d-flex align-items-center gap-2 text-secondary">
        {scan.isFetching ? <IconLoader2 size={16} className="kx-spin" /> : <IconSearch size={16} />}
        Searching the local network for servers waiting with this key…
      </div>
      {scan.error && <Alert variant="danger">{errorText(scan.error)}</Alert>}
      <div className="kx-join-list">
        {all.length === 0 ? (
          <div className="text-secondary py-3">
            No server found yet. Make sure the new server shows <em>Waiting to be added</em>.
            {(scan.data?.other_key ?? 0) > 0 && (
              <div className="mt-1">
                {scan.data!.other_key} server{scan.data!.other_key === 1 ? ' waits' : 's wait'} with another key: type
                the key shown here on {scan.data!.other_key === 1 ? 'it' : 'them'}.
              </div>
            )}
          </div>
        ) : (
          all.map((c) => (
            <button
              key={c.address}
              type="button"
              className={`kx-join-item ${picked?.address === c.address ? 'active' : ''}`}
              onClick={() => onPick(c)}
            >
              <IconServer2 size={22} />
              <span className="flex-fill text-start">
                <strong>{c.name}</strong> <span className="text-secondary">{c.address}</span>
                <span className="d-block small text-secondary">
                  KairoX {c.version} · {c.cpus} CPUs · {bytes(c.memory_total)} memory ·{' '}
                  {bytes(Math.max(0, c.disk_total - c.disk_used))} disk free
                </span>
              </span>
              {picked?.address === c.address && <IconCheck size={20} />}
            </button>
          ))
        )}
      </div>
      <Form
        className="d-flex gap-2 align-items-start"
        onSubmit={(e) => {
          e.preventDefault()
          if (address.trim()) ask.mutate()
        }}
      >
        <Form.Group controlId="kx-join-address" className="flex-fill">
          <Form.Label className="small">Not listed? Enter its IP address or host name</Form.Label>
          <Form.Control value={address} onChange={(e) => setAddress(e.target.value)} placeholder="10.0.0.24 or kx-4:8080" />
        </Form.Group>
        <Button type="submit" variant="secondary" style={{ marginTop: 26 }} disabled={!address.trim() || ask.isPending}>
          {ask.isPending ? 'Searching…' : 'Search'}
        </Button>
      </Form>
      {ask.error && <Alert variant="danger">{errorText(ask.error)}</Alert>}
      {ask.data?.problem && <Alert variant="warning">{ask.data.problem}</Alert>}
      <div className="d-flex gap-2">
        <Button variant="secondary" onClick={onBack}>
          Back
        </Button>
        <Button onClick={onNext} disabled={!picked}>
          Next
        </Button>
      </div>
    </div>
  )
}

function Check({ ok, wait, children }: { ok: boolean; wait?: boolean; children: ReactNode }) {
  return (
    <div className={`kx-check ${ok ? 'ok' : ''}`}>
      {ok ? <IconCheck size={18} /> : wait ? <IconLoader2 size={18} className="kx-spin" /> : <IconCircleDashed size={18} />}
      {children}
    </div>
  )
}

function JoinStep({
  picked,
  role,
  added,
  storageJoins,
  pending,
  error,
  onJoin,
  onBack,
  v,
}: {
  picked: JoinCandidate
  role: string
  added: string | null
  storageJoins: boolean
  pending: boolean
  error: unknown
  onJoin: () => void
  onBack: () => void
  v: ClusterView
}) {
  const roleTitle = ROLES.find((r) => r.id === role)?.title
  const storage = useQuery({
    queryKey: ['storage-control'],
    queryFn: api.storageControl,
    refetchInterval: 4000,
    enabled: !!added && storageJoins,
  })
  if (!added)
    return (
      <>
        <p>
          Add <strong>{picked.name}</strong> ({picked.address}) as a <strong>{roleTitle}</strong> server. It gets this
          cluster’s name, secret and storage, so the same logins and API keys work there, and restarts into the
          cluster.
        </p>
        {picked.storage_helper ? (
          <Alert variant="info">
            Its own Cassandra joins the storage cluster too: it starts empty and copies its share from the others, so
            the cluster gets its disk space. What it stored while it ran alone stays on its disk, set aside. The first
            time, this server’s Cassandra restarts once so the others can reach it.
          </Alert>
        ) : (
          picked.storage === 'memory' && (
            <Alert variant="info">
              {picked.name} keeps its data in memory; what it stored while it ran alone is not moved into the cluster.
            </Alert>
          )
        )}
        {!!error && <Alert variant="danger">{errorText(error)}</Alert>}
        <div className="d-flex gap-2">
          <Button variant="secondary" onClick={onBack} disabled={pending}>
            Back
          </Button>
          <Button onClick={onJoin} disabled={pending}>
            {pending ? (picked.storage_helper ? 'Preparing the storage…' : 'Sending the settings…') : `Add ${picked.name}`}
          </Button>
        </div>
      </>
    )
  const m = v.members.find((x) => x.id === added)
  const owns = role !== 'query'
  const checks = [
    { ok: true, text: 'Settings sent; the server restarts' },
    { ok: !!m?.alive, text: 'Restarted and connected to the cluster' },
    { ok: !!m?.alive && (!owns || m.shards > 0), text: owns ? 'Takes its share of the writes' : 'Answers queries' },
    { ok: !!m?.alive && m.stats.storage_ok, text: 'Reaches the storage' },
    { ok: !!m?.alive && m.stats.wal_backlog === 0, text: 'Write-ahead log caught up' },
    ...(storageJoins ? [storageCheck(picked.address, storage.data?.status)] : []),
    {
      ok: m?.clock_offset_ms != null && Math.abs(m.clock_offset_ms) < 1000,
      text: m?.clock_offset_ms != null ? `Clock within 1 second (${Math.abs(m.clock_offset_ms)} ms)` : 'Clock within 1 second',
    },
  ]
  const done = checks.every((c) => c.ok)
  const firstOpen = checks.findIndex((c) => !c.ok)
  return (
    <>
      <div className="mb-3">
        {checks.map((c, i) => (
          <Check key={c.text} ok={c.ok} wait={i === firstOpen}>
            {c.text}
          </Check>
        ))}
      </div>
      {done ? (
        <Alert variant="success" className="d-flex align-items-center gap-2">
          <IconCheck size={18} />
          <span>
            <strong>{added}</strong> is in the cluster. Watch it on the <Link to="/cluster/sync">Sync</Link> page.
          </span>
        </Alert>
      ) : (
        <div className="text-secondary small">
          {storageJoins
            ? 'Usually under a minute; copying its share of the stored data can take longer with a lot of data.'
            : 'This usually takes under a minute.'}
        </div>
      )}
    </>
  )
}

/** The new server's Cassandra in the storage cluster: joining (copying its share), then up. */
function storageCheck(address: string, s: HelperStatus | null | undefined) {
  const host = address.replace(/^\[/, '').replace(/\]?:\d+$/, '')
  const n = s?.nodes.find((x) => x.address === host)
  const st = s?.streams
  const pct = st && st.send_total > 0 ? Math.min(100, Math.round((st.sent / st.send_total) * 100)) : null
  if (n?.state === 'UN') return { ok: true, text: `Its Cassandra joined the storage cluster (${n.load})` }
  if (n?.state === 'UJ')
    return { ok: false, text: `Its Cassandra copies its share of the data${pct != null ? ` (${pct}%)` : ''}` }
  return { ok: false, text: 'Its Cassandra joins the storage cluster' }
}

// ---------------------------------------------------------------- join a cluster (new server)

const clusterKey = (c: NearbyCluster) => `${c.name}/${c.id}`

export function JoinClusterPage() {
  const auth = useAuth()
  const qc = useQueryClient()
  const state = useQuery({ queryKey: ['joining'], queryFn: api.joining, refetchInterval: 2000, enabled: auth.isAdmin })
  // The chosen cluster; 'any' waits with a key for a cluster that cannot be asked from here.
  const [chosen, setChosen] = useState<NearbyCluster | 'any' | null>(null)
  const stop = useMutation({ mutationFn: api.stopWaiting, onSuccess: (s) => qc.setQueryData(['joining'], s) })
  const s = state.data
  useReloadAfterRestart(!!s?.joined_as, '/cluster')
  if (!auth.isAdmin) return <div className="text-secondary p-3">Joining a cluster needs an administrator.</div>
  return (
    <>
      <SubPageHeader title="Join a cluster" help="clusterJoin">
        Add this server to a cluster that already runs. Choose the cluster, then type its join key.
      </SubPageHeader>
      <Card className="kx-join-card">
        <Card.Body className="kx-join-body">
          {!s ? (
            state.error ? (
              <Alert variant="danger">{errorText(state.error)}</Alert>
            ) : (
              <div className="text-secondary">Loading…</div>
            )
          ) : s.in_cluster ? (
            <Alert variant="info">
              This server is already in a cluster. Add more servers from <Link to="/cluster/add">Add a server</Link>.
            </Alert>
          ) : s.joined_as ? (
            <div className="d-flex align-items-center gap-2">
              <IconLoader2 className="kx-spin" size={20} />
              <span>
                Joined {s.cluster ? <strong>{s.cluster}</strong> : 'the cluster'} as <strong>{s.joined_as}</strong>.
                Restarting into the cluster; this page reloads by itself. Then sign in here with the same
                username and password you use on the cluster’s other servers.
              </span>
            </div>
          ) : s.waiting ? (
            <>
              <div className="kx-join-wait">
                <IconLoader2 className="kx-spin" size={26} />
                {s.asking ? (
                  <div>
                    <div className="h3 mb-1">Joining {s.cluster}</div>
                    <div className="text-secondary">
                      The cluster checks the key and sends its settings. The first time, it also prepares its storage,
                      which can take a few minutes.
                    </div>
                  </div>
                ) : (
                  <div>
                    <div className="h3 mb-1">Waiting to be added</div>
                    <div className="text-secondary">
                      {s.problem ?? (
                        <>
                          On the server you got the key from, <strong>{s.name}</strong> now shows up under Find. Choose
                          it there and pick its role.
                        </>
                      )}{' '}
                      If it does not show up, search for this server’s address there.
                    </div>
                  </div>
                )}
              </div>
              <Button variant="secondary" className="align-self-start" onClick={() => stop.mutate()} disabled={stop.isPending}>
                <IconX size={16} className="me-1" />
                {s.asking ? 'Cancel' : 'Stop waiting'}
              </Button>
            </>
          ) : chosen ? (
            <KeyStep
              key={chosen === 'any' ? 'any' : clusterKey(chosen)}
              cluster={chosen}
              memory={s.storage === 'memory'}
              problem={s.problem ?? null}
              onBack={() => {
                // Forget why the last try failed: it is about that cluster.
                stop.mutate()
                setChosen(null)
              }}
            />
          ) : (
            <ChooseCluster onChoose={setChosen} />
          )}
        </Card.Body>
      </Card>
    </>
  )
}

/** The clusters on the network, each with a Join button. */
function ChooseCluster({ onChoose }: { onChoose: (c: NearbyCluster | 'any') => void }) {
  const [address, setAddress] = useState('')
  const [typed, setTyped] = useState<NearbyCluster[]>([])
  const scan = useQuery({ queryKey: ['nearby-clusters'], queryFn: () => api.nearbyClusters(), refetchInterval: 6000 })
  const ask = useMutation({
    mutationFn: () => api.nearbyClusters(address.trim()),
    onSuccess: (r) =>
      setTyped((t) => [...t.filter((c) => !r.clusters.some((x) => clusterKey(x) === clusterKey(c))), ...r.clusters]),
  })
  const found = scan.data?.clusters ?? []
  const all = [...found, ...typed.filter((t) => !found.some((c) => clusterKey(c) === clusterKey(t)))]
  return (
    <div className="d-flex flex-column gap-3" style={{ minHeight: 0, flex: 1 }}>
      <div className="d-flex align-items-center gap-2 text-secondary">
        {scan.isFetching ? <IconLoader2 size={16} className="kx-spin" /> : <IconSearch size={16} />}
        {all.length > 0 ? 'Clusters on your network' : 'Looking for clusters on your network…'}
      </div>
      {scan.error && <Alert variant="danger">{errorText(scan.error)}</Alert>}
      <div className="kx-join-list kx-join-clusters">
        {all.length === 0
          ? scan.data && (
              <div className="text-secondary py-3">
                No cluster found yet. Clusters on another network, and those on an older KairoX, are not listed.
              </div>
            )
          : all.map((c) => <ClusterItem key={clusterKey(c)} c={c} onJoin={() => onChoose(c)} />)}
      </div>
      <Form
        className="d-flex gap-2 align-items-start"
        onSubmit={(e) => {
          e.preventDefault()
          if (address.trim()) ask.mutate()
        }}
      >
        <Form.Group controlId="kx-cluster-address" className="flex-fill">
          <Form.Label className="small">Not listed? Enter the IP address or host name of one of its servers</Form.Label>
          <Form.Control value={address} onChange={(e) => setAddress(e.target.value)} placeholder="10.0.0.21 or kx-1:8080" />
        </Form.Group>
        <Button type="submit" variant="secondary" style={{ marginTop: 26 }} disabled={!address.trim() || ask.isPending}>
          {ask.isPending ? 'Searching…' : 'Search'}
        </Button>
      </Form>
      {ask.error && <Alert variant="danger">{errorText(ask.error)}</Alert>}
      {ask.data?.problem && <Alert variant="warning">{ask.data.problem}</Alert>}
      <Button variant="link" size="sm" className="px-0 align-self-start" onClick={() => onChoose('any')}>
        I have a key, but the cluster cannot be found from here
      </Button>
    </div>
  )
}

function ClusterItem({ c, onJoin }: { c: NearbyCluster; onJoin?: () => void }) {
  const more = c.server_count - Math.min(c.servers.length, 3)
  return (
    <div className="kx-join-item">
      <IconServer2 size={22} />
      <span className="flex-fill text-start">
        <strong>{c.name}</strong>
        <span className="text-secondary">
          {' '}
          · {c.server_count} server{c.server_count === 1 ? '' : 's'} · KairoX {c.version}
        </span>
        <span className="d-block small text-secondary">
          {c.servers
            .slice(0, 3)
            .map((x) => `${x.name} (${x.address})`)
            .join(', ')}
          {more > 0 && ` and ${more} more`}
        </span>
      </span>
      {onJoin && (
        <Button size="sm" onClick={onJoin} aria-label={`Join ${c.name}, ${c.servers[0]?.address ?? ''}`}>
          Join
        </Button>
      )}
    </div>
  )
}

/** Type the key of the chosen cluster, pick the role and join. */
function KeyStep({
  cluster,
  memory,
  problem,
  onBack,
}: {
  cluster: NearbyCluster | 'any'
  memory: boolean
  problem: string | null
  onBack: () => void
}) {
  const qc = useQueryClient()
  const [key, setKey] = useState('')
  const [role, setRole] = useState('all')
  const any = cluster === 'any'
  const join = useMutation({
    mutationFn: () =>
      any
        ? api.waitToJoin(key)
        : api.joinCluster({ cluster: cluster.name, addresses: cluster.servers.map((s) => s.address), key, role }),
    onSuccess: (s) => qc.setQueryData(['joining'], s),
  })
  return (
    <Form
      className="kx-join-keyform"
      onSubmit={(e) => {
        e.preventDefault()
        join.mutate()
      }}
    >
      {!any && <ClusterItem c={cluster} />}
      <Form.Group controlId="kx-join-key" style={{ maxWidth: 460 }}>
        <Form.Label>{any ? 'Join key' : `Join key of ${cluster.name}`}</Form.Label>
        <Form.Control
          value={key}
          onChange={(e) => setKey(e.target.value.toUpperCase())}
          placeholder="ABCD-EFGH"
          className="kx-num"
          style={{ fontSize: 22, letterSpacing: '0.15em' }}
          autoComplete="off"
          autoFocus
        />
        <Form.Text>
          {any
            ? 'From Cluster → Add a server on a server of the cluster. Then find this server from there and add it.'
            : `From Cluster → Add a server on a server of ${cluster.name}. It works for 15 minutes and for one server.`}
        </Form.Text>
      </Form.Group>
      {!any && (
        <div>
          <div className="form-label">What this server does in the cluster</div>
          <div className="kx-role-grid" role="radiogroup" aria-label="Role">
            {ROLES.filter((r) => !r.disabled).map((r) => (
              <button
                key={r.id}
                type="button"
                role="radio"
                aria-checked={role === r.id}
                className={`kx-role ${role === r.id ? 'active' : ''}`}
                onClick={() => setRole(r.id)}
              >
                <strong>{r.title}</strong>
                <span className="text-secondary small">{r.text}</span>
              </button>
            ))}
          </div>
        </div>
      )}
      <div className="text-secondary small">
        This server restarts when it joins, and you sign in again with the username and password you use on{' '}
        {any ? 'the cluster’s servers' : cluster.servers[0].name}. This server’s own users and passwords stop working.{' '}
        {memory && 'It switches to the cluster’s database. '}Data it stored alone is not moved into the cluster.
      </div>
      {join.error ? (
        <Alert variant="danger">{errorText(join.error)}</Alert>
      ) : (
        problem && <Alert variant="danger">{problem}</Alert>
      )}
      <div className="d-flex gap-2">
        <Button variant="secondary" onClick={onBack}>
          Back
        </Button>
        <Button type="submit" disabled={key.replace(/[^A-Za-z0-9]/g, '').length !== 8 || join.isPending}>
          {any ? 'Wait to be added' : `Join ${cluster.name}`}
        </Button>
      </div>
    </Form>
  )
}
