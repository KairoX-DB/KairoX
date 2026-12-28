import { IconFileZip, IconFlame } from '@tabler/icons-react'
import { useQuery } from '@tanstack/react-query'
import { useId, useMemo, useState } from 'react'
import { Link, Navigate, useSearchParams } from 'react-router'
import { api, type ClusterMember, type ClusterView, type StatsSample } from '../api/client.ts'
import { useAuth } from '../auth.tsx'
import { ROLE_PLAIN, ago, rate } from '../cluster.ts'
import TimeChart, { type SeriesStyle } from '../components/TimeChart.tsx'
import { type Health, nodeHealth, parseStatus } from '../nodeHealth.ts'
import { palette, useThemeName } from '../theme.ts'

const RANGES = ['15m', '1h', '6h', '24h', '7d'] as const
type Range = (typeof RANGES)[number]

const fmt = (n: number) =>
  n >= 1e6 ? `${(n / 1e6).toFixed(1)}M` : n >= 1e3 ? `${(n / 1e3).toFixed(1)}k` : n >= 10 ? n.toFixed(0) : n.toFixed(1)
const gb = (b: number) => (b >= 1e12 ? `${(b / 1e12).toFixed(1)} TB` : `${(b / 1e9).toFixed(1)} GB`)
const uptime = (s: number) => {
  const d = Math.floor(s / 86400)
  const h = Math.floor((s % 86400) / 3600)
  return d ? `${d}d ${h}h` : `${h}h ${Math.floor((s % 3600) / 60)}m`
}

function Ring({ pct, label }: { pct: number; label: string }) {
  const id = useId()
  const C = 2 * Math.PI * 32
  const p = Math.max(0, Math.min(100, pct))
  return (
    <svg role="img" aria-label={`${label} ${Math.round(p)} percent used`} width="84" height="84" viewBox="0 0 84 84" className="flex-none">
      <defs>
        <linearGradient id={id} x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" stopColor="#FF5C8A" />
          <stop offset="1" stopColor="#FFB054" />
        </linearGradient>
      </defs>
      <circle cx="42" cy="42" r="32" fill="none" stroke="var(--kx-track)" strokeWidth="9" />
      <circle
        cx="42"
        cy="42"
        r="32"
        fill="none"
        stroke={`url(#${id})`}
        strokeWidth="9"
        strokeLinecap="round"
        strokeDasharray={`${((p / 100) * C).toFixed(1)} ${C.toFixed(1)}`}
        transform="rotate(-90 42 42)"
      />
      <text x="42" y="47" textAnchor="middle" fontFamily="Space Grotesk, sans-serif" fontSize="18" fontWeight="700" fill="var(--kx-text)">
        {Math.round(p)}%
      </text>
    </svg>
  )
}

function Spark({ values, color }: { values: number[]; color: string }) {
  if (values.length < 2) return <div className="kx-spark" />
  const d =
    'M' +
    values
      .map((v, i) => `${((i * 200) / (values.length - 1)).toFixed(1)} ${(40 - (Math.max(0, Math.min(100, v)) / 100) * 40).toFixed(1)}`)
      .join(' L')
  return (
    <svg aria-hidden="true" viewBox="0 0 200 40" preserveAspectRatio="none" className="kx-spark">
      <path d={d} fill="none" stroke={color} strokeWidth="2" vectorEffect="non-scaling-stroke" strokeLinejoin="round" />
    </svg>
  )
}

function Bar({ label, pct, color }: { label: string; pct: number; color: string }) {
  return (
    <div className="kx-bar">
      <span className="kx-bar-label">{label}</span>
      <span className="kx-bar-track">
        <span style={{ width: `${Math.max(0, Math.min(100, pct))}%`, background: `linear-gradient(90deg, #8B7CF6, ${color})` }} />
      </span>
      <span className="kx-bar-val kx-num">{Math.round(pct)}%</span>
    </div>
  )
}

const HEALTH_COLOR: Record<Health, string> = {
  healthy: 'var(--kx-ok)',
  warning: 'var(--kx-warn)',
  down: 'var(--kx-bad)',
}

function HealthDot({ health }: { health: Health }) {
  const c = HEALTH_COLOR[health]
  return <span className="kx-dot" style={{ background: c, boxShadow: `0 0 0 3px color-mix(in srgb, ${c} 22%, transparent)` }} />
}

function HealthState({ health, children }: { health: Health; children: string }) {
  return (
    <span className="ms-auto fw-semibold" style={{ fontSize: 12, color: HEALTH_COLOR[health] }}>
      {children}
    </span>
  )
}

/** Shown while beast mode is on; administrators get to the switch from it. */
function BeastBadge({ waiting, link }: { waiting: number; link: boolean }) {
  const label = (
    <>
      <IconFlame size={15} aria-hidden="true" />
      Beast mode
      {waiting > 0 && <span className="fw-normal"> · {waiting} waiting</span>}
    </>
  )
  const title = 'Beast mode is on: long queries use every CPU core, one after the other'
  return link ? (
    <Link to="/settings/performance" className="kx-beast-badge" title={title}>
      {label}
    </Link>
  ) : (
    <span className="kx-beast-badge" title={title}>
      {label}
    </span>
  )
}

/**
 * Whether stored history is compressed every day. Everyone sees that it is on;
 * administrators also see that it is off or failed, and get to the switch.
 */
function CompressionBadge({ on, failed, link }: { on: boolean; failed: boolean; link: boolean }) {
  if (!link && !on) return null
  const bad = link && on && failed
  const title = bad
    ? 'The last daily compression of stored history failed. Jobs says why.'
    : on
      ? 'Stored history is compressed once a day: smaller on disk, and charts over long ranges load faster'
      : 'Stored history is not compressed every day. Turn it on for faster charts over long ranges.'
  const label = (
    <>
      <IconFileZip size={15} aria-hidden="true" />
      Daily compression {bad ? 'failed' : on ? 'on' : 'off'}
    </>
  )
  const cls = `kx-pack-badge${bad ? ' bad' : on ? ' on' : ''}`
  return link ? (
    <Link to="/jobs/pack" className={cls} title={title}>
      {label}
    </Link>
  ) : (
    <span className={cls} title={title}>
      {label}
    </span>
  )
}

/** Name, size, leader and total load of the cluster this server is in. */
function ClusterSummary({ v }: { v: ClusterView }) {
  const alive = v.members.filter((m) => m.alive)
  const facts = [
    { label: 'Cluster', value: v.cluster_id },
    { label: 'Nodes up', value: `${alive.length} of ${v.members.length}` },
    { label: 'Leader', value: v.leader ?? 'none yet' },
    { label: 'Total ingest', value: rate(alive.reduce((a, m) => a + m.stats.points_per_sec, 0)) },
  ]
  return (
    <dl className="kx-chip kx-cluster-facts">
      {facts.map((f) => (
        <div key={f.label}>
          <dt className="kx-sub">{f.label}</dt>
          <dd className="kx-num text-truncate" title={f.value}>
            {f.value}
          </dd>
        </div>
      ))}
    </dl>
  )
}

/** Role, address and load of one cluster member, or when it was last heard. */
function memberLine(m: ClusterMember) {
  const role = ROLE_PLAIN[m.role] ?? m.role
  const load = m.alive ? `${rate(m.stats.points_per_sec)} ingest` : `last heard ${ago(m.last_seen_ms)}`
  return [m.alive && m.stats.leader && 'Leader', role, m.http || m.rpc, load].filter(Boolean).join(' · ')
}

export default function Overview() {
  const [params] = useSearchParams()
  const [range, setRange] = useState<Range>('1h')
  const theme = useThemeName()
  const p = palette(theme)
  const stats = useQuery({ queryKey: ['stats', range], queryFn: () => api.stats(range), refetchInterval: 10_000 })
  const metrics = useQuery({ queryKey: ['server-metrics'], queryFn: api.serverMetrics, refetchInterval: 10_000 })
  const names = useQuery({ queryKey: ['metricnames'], queryFn: api.metricNames })
  const health = useQuery({ queryKey: ['health-status'], queryFn: api.healthStatus, refetchInterval: 15_000 })
  // The other servers of a cluster; admins only, as on the Cluster page.
  const { isAdmin } = useAuth()
  const cluster = useQuery({ queryKey: ['cluster'], queryFn: api.cluster, enabled: isAdmin, refetchInterval: 15_000 })
  const version = useQuery({ queryKey: ['version'], queryFn: api.version })

  const samples = useMemo<StatsSample[]>(() => stats.data?.samples ?? [], [stats.data])
  const chart = useMemo(
    () =>
      [samples.map((s) => s.t / 1000), samples.map((s) => s.ingest), samples.map((s) => s.queries)] as [
        number[],
        number[],
        number[],
      ],
    [samples],
  )
  const series = useMemo<SeriesStyle[]>(
    () => [
      { label: 'Ingest (points/s)', area: true },
      { label: 'Queries (per s)', dash: true, right: true },
    ],
    [],
  )
  const format = useMemo<[(v: number) => string, (v: number) => string]>(() => [fmt, fmt], [])

  // Old bookmarks of the query explorer pointed at / with ?q=.
  if (params.get('q')) return <Navigate to={`/query?${params.toString()}`} replace />

  const last = samples.at(-1)
  const host = stats.data?.host
  const m = metrics.data ?? {}
  const checks = health.isError ? [] : (health.data ?? []).map(parseStatus)
  const nodes = nodeHealth(checks, health.isError, cluster.isError ? undefined : cluster.data)
  // Set only while this server is in a cluster and answers.
  const inCluster = !health.isError && !cluster.isError && cluster.data?.enabled ? cluster.data : undefined
  const healthLoading = health.isPending || (isAdmin && cluster.isPending && !health.isError)
  const nodeCount = (h: Health) => (healthLoading ? '…' : nodes.filter((n) => n.health === h).length)
  const backlog = m.kairox_wal_backlog_records ?? 0
  const latency = (() => {
    const q = samples.reduce((n, s) => n + s.queries, 0)
    return q > 0 ? samples.reduce((n, s) => n + s.latency_ms * s.queries, 0) / q : 0
  })()
  const memPct = host?.memory_total ? (host.memory_used / host.memory_total) * 100 : 0
  const diskPct = host?.disk_total ? (host.disk_used / host.disk_total) * 100 : 0
  const peakCpu = samples.reduce((n, s) => Math.max(n, s.cpu), 0)

  const kpis = [
    {
      label: 'Ingest rate',
      own: true,
      value: fmt(last?.ingest ?? 0),
      unit: 'points/s',
      note: `${fmt(m.kairox_points_received_total ?? 0)} points since start`,
      color: p.series[0],
    },
    {
      label: 'Query rate',
      own: true,
      value: fmt(last?.queries ?? 0),
      unit: 'queries/s',
      note: latency ? `Mean query time ${latency.toFixed(0)} ms` : 'No queries in this range',
      color: p.series[1],
    },
    {
      label: 'Metrics',
      own: false,
      value: names.data ? names.data.length.toLocaleString() : '…',
      unit: names.data?.length === 1 ? 'name' : 'names',
      note: `${fmt(m.kairox_flushed_points_total ?? 0)} points written to storage`,
      color: p.series[2],
    },
    {
      label: 'Write buffer',
      own: true,
      value: backlog.toLocaleString(),
      unit: 'records waiting',
      note: m.kairox_backend_up === 0 ? 'Storage is not accepting writes' : 'Storage reachable',
      color: m.kairox_backend_up === 0 ? 'var(--kx-bad)' : p.ok,
    },
  ]

  const resources = [
    {
      label: 'CPU',
      pct: host?.cpu ?? 0,
      big: host?.cpus ? `${host.cpus} cores` : '…',
      sub: samples.length ? `Peak ${peakCpu.toFixed(0)}% in this range` : 'Collecting…',
      spark: samples.map((s) => s.cpu),
      color: p.series[0],
    },
    {
      label: 'Memory',
      pct: memPct,
      big: host?.memory_total ? `${gb(host.memory_used)} of ${gb(host.memory_total)}` : '…',
      sub: 'Host memory in use',
      spark: samples.map((s) => s.memory),
      color: '#8B7CF6',
    },
    {
      label: 'Disk',
      pct: diskPct,
      big: host?.disk_total ? `${gb(host.disk_used)} of ${gb(host.disk_total)}` : 'Unknown',
      sub: 'Disk of the data directory',
      spark: [] as number[],
      color: p.series[1],
    },
  ]

  return (
    <div className="kx-overview">
      <header className="kx-header">
        <div className="d-flex flex-column gap-1 me-auto">
          <div className="d-flex flex-wrap align-items-center gap-2">
            <h1 className="kx-title">Overview</h1>
            {m.kairox_daily_compression !== undefined && (
              <CompressionBadge
                on={m.kairox_daily_compression === 1}
                failed={m.kairox_daily_compression_failed === 1}
                link={isAdmin}
              />
            )}
            {m.kairox_beast_mode === 1 && <BeastBadge waiting={m.kairox_long_queries_waiting ?? 0} link={isAdmin} />}
          </div>
          <span className="kx-sub">
            {version.data?.version ?? 'KairoX'}
            {host ? ` · host up ${uptime(host.uptime_secs)}` : ''} · load is kept in memory since the server started
          </span>
        </div>
        <div role="group" aria-label="Time range" className="kx-pills kx-glass">
          {RANGES.map((r) => (
            <button key={r} type="button" className={`kx-pill${r === range ? ' on' : ''}`} onClick={() => setRange(r)}>
              {r}
            </button>
          ))}
        </div>
      </header>

      <div className="kx-kpis">
        {kpis.map((k) => (
          <div key={k.label} className="kx-glass kx-kpi">
            <div className="kx-kpi-label">
              <span aria-hidden="true" style={{ width: 10, height: 10, borderRadius: 3, background: k.color }} />
              {k.label}
              {inCluster && k.own && (
                <span className="ms-auto fw-normal" style={{ fontSize: 12 }}>
                  this server
                </span>
              )}
            </div>
            <div className="d-flex align-items-baseline gap-2">
              <span className="kx-kpi-value kx-num">{k.value}</span>
              <span className="kx-sub">{k.unit}</span>
            </div>
            <div className="kx-kpi-note">{k.note}</div>
          </div>
        ))}
      </div>

      <div className="kx-ov-grid">
        <section className="kx-glass kx-panel kx-ov-load" aria-label="Ingest and query rate">
          <div className="d-flex flex-wrap align-items-center gap-3">
            <h2 className="kx-panel-title me-auto">Load · ingest and query rate{inCluster && ' · this server'}</h2>
            {stats.isError && <span className="kx-sub">Could not load: {stats.error.message}</span>}
          </div>
          {samples.length > 1 ? (
            <TimeChart data={chart} series={series} format={format} />
          ) : (
            <div className="kx-empty">
              <div className="fw-semibold" style={{ color: 'var(--kx-text)' }}>
                Collecting load data
              </div>
              <div className="small">The server records its load every 10 seconds. The chart fills in shortly.</div>
            </div>
          )}
        </section>

        <section className="kx-glass kx-panel kx-ov-nodes" aria-label="Node health">
          <div className="d-flex align-items-center px-1">
            <h2 className="kx-panel-title me-auto">Node health</h2>
            <Link to="/cluster" className="fw-semibold text-decoration-none" style={{ fontSize: 13 }}>
              Open Cluster
            </Link>
          </div>
          {inCluster && <ClusterSummary v={inCluster} />}
          <div className={`kx-health-counts${inCluster ? ' compact' : ''}`}>
            <div className="kx-chip">
              <div className="kx-count" style={{ color: 'var(--kx-ok)' }}>
                {nodeCount('healthy')}
              </div>
              <div className="kx-sub">Healthy</div>
            </div>
            <div className="kx-chip">
              <div className="kx-count" style={{ color: 'var(--kx-warn)' }}>
                {nodeCount('warning')}
              </div>
              <div className="kx-sub">Warning</div>
            </div>
            <div className="kx-chip">
              <div className="kx-count">{nodeCount('down')}</div>
              <div className="kx-sub">Down</div>
            </div>
          </div>
          {!isAdmin && (
            <div className="kx-sub px-1" style={{ fontSize: 12 }}>
              Counts this server only. Administrators see every server of a cluster.
            </div>
          )}
          {cluster.isError && !health.isError && (
            <div className="kx-sub px-1" style={{ fontSize: 12 }}>
              Counts this server only. Could not load the others: {cluster.error.message}
            </div>
          )}
          <ul className="kx-node-list">
            {!healthLoading &&
              nodes.map((n) => (
                <li key={n.id} className="kx-chip kx-node">
                  <div className="d-flex align-items-center gap-2">
                    <HealthDot health={n.health} />
                    <span className="fw-semibold text-truncate">{n.id}</span>
                    {n.self && n.id !== 'This node' && <span className="kx-sub">(this server)</span>}
                    <HealthState health={n.health}>{n.state}</HealthState>
                  </div>
                  {n.member && (
                    <div className="kx-sub text-truncate" style={{ fontSize: 12 }} title={memberLine(n.member)}>
                      {memberLine(n.member)}
                    </div>
                  )}
                  {/* An older version does not report its memory. */}
                  {!n.self && n.member?.alive && !!n.member.stats.memory && (
                    <div className="d-flex gap-3">
                      <Bar label="CPU" pct={n.member.stats.cpu ?? 0} color={p.series[0]} />
                      <Bar label="RAM" pct={n.member.stats.memory} color={p.series[1]} />
                    </div>
                  )}
                  {n.self && (
                    <>
                      <div className="d-flex gap-3">
                        <Bar label="CPU" pct={host?.cpu ?? 0} color={p.series[0]} />
                        <Bar label="RAM" pct={memPct} color={p.series[1]} />
                      </div>
                      {/* In a cluster only what is wrong, so the other nodes stay in view. */}
                      {inCluster && checks.some((c) => !c.ok) && (
                        <div className="d-flex flex-wrap gap-3" style={{ fontSize: 12 }}>
                          {checks
                            .filter((c) => !c.ok)
                            .map((c) => (
                              <span key={c.name} className="d-inline-flex align-items-center gap-2" title={c.detail}>
                                <HealthDot health="warning" />
                                {c.name}: {c.state}
                              </span>
                            ))}
                        </div>
                      )}
                      {!inCluster && checks.length > 0 && (
                        <ul className="kx-node-checks" aria-label="Checks">
                          {checks.map((c) => (
                            <li key={c.name}>
                              <div className="d-flex align-items-center gap-2">
                                <HealthDot health={c.ok ? 'healthy' : 'warning'} />
                                <span className="fw-semibold">{c.name}</span>
                                <HealthState health={c.ok ? 'healthy' : 'warning'}>{c.state}</HealthState>
                              </div>
                              {c.detail && (
                                <div className="kx-sub" style={{ fontSize: 12 }}>
                                  {c.detail}
                                </div>
                              )}
                            </li>
                          ))}
                        </ul>
                      )}
                    </>
                  )}
                </li>
              ))}
          </ul>
        </section>

        <div className="kx-ov-res">
          {resources.map((g) => (
            <section key={g.label} className="kx-glass kx-panel kx-res" aria-label={g.label}>
              <div className="d-flex align-items-center">
                <h2 className="kx-panel-title me-auto" style={{ fontSize: 15 }}>
                  {g.label}
                </h2>
                <span className="kx-sub" style={{ fontSize: 12 }}>
                  this host
                </span>
              </div>
              <div className="d-flex align-items-center gap-3">
                <Ring pct={g.pct} label={g.label} />
                <div className="d-flex flex-column gap-1 min-w-0">
                  <span className="fw-bold" style={{ fontSize: 15 }}>
                    {g.big}
                  </span>
                  <span className="kx-sub" style={{ fontSize: 12.5 }}>
                    {g.sub}
                  </span>
                </div>
              </div>
              <Spark values={g.spark} color={g.color} />
            </section>
          ))}
        </div>
      </div>
    </div>
  )
}
