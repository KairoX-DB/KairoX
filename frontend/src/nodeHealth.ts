// Node health on the Overview: one entry per server, never per check.

import type { ClusterMember, ClusterView } from './api/client.ts'

export type Health = 'healthy' | 'warning' | 'down'

export interface Check {
  name: string
  ok: boolean
  state: string
  detail: string
}

export interface NodeHealth {
  id: string
  self: boolean
  health: Health
  /** What to show next to the name, such as "Running" or "Storage down". */
  state: string
  /** What the cluster knows about it; not set on a server that works alone. */
  member?: ClusterMember
}

/** Status lines from /health/status, such as "WAL: OK (backlog 0 records, ...)". */
export function parseStatus(line: string): Check {
  const [label, rest = ''] = line.split(/:\s(.*)/s)
  const name = label.replace('Datastore-Query', 'Storage')
  // A server without another one to copy its log to: nothing is wrong with it.
  if (rest.startsWith('no peer')) return { name, ok: true, state: 'No peer', detail: 'no other server to copy to' }
  const ok = rest.startsWith('OK')
  const detail = rest.replace(/^\w+\s*/, '').replace(/^\(|\)$/g, '')
  return { name, ok, state: ok ? 'Healthy' : rest.split(/\s/)[0] || 'unknown', detail }
}

function memberHealth(m: ClusterMember): Pick<NodeHealth, 'health' | 'state'> {
  // Same order as the State badge on Cluster > Servers.
  // A stopped server keeps the leaving mark it set on its way out.
  if (!m.alive) return { health: 'down', state: 'Down' }
  if (m.leaving) return { health: 'warning', state: 'Leaving' }
  if (!m.stats.storage_ok) return { health: 'warning', state: 'Storage down' }
  return { health: 'healthy', state: 'Running' }
}

/**
 * Every server and its health: down first, then warnings, then healthy ones,
 * and this one first among equals. `cluster` is undefined when it
 * is not known (not an administrator, or it could not be loaded). When this
 * server does not answer, what it last said about the others is out of date,
 * so only this server is listed.
 */
export function nodeHealth(checks: Check[], unreachable: boolean, cluster?: ClusterView): NodeHealth[] {
  const me = cluster?.members.find((m) => m.id === cluster.node_id)
  const self = { id: cluster?.enabled ? cluster.node_id : 'This node', self: true }
  if (unreachable) return [{ ...self, health: 'down', state: 'Unreachable' }]
  let own = me ? memberHealth(me) : { health: 'healthy' as Health, state: 'Running' }
  if (own.health === 'healthy' && checks.some((c) => !c.ok)) own = { health: 'warning', state: 'Needs attention' }
  const others = (cluster?.members ?? [])
    .filter((m) => m !== me)
    .map((m) => ({ id: m.id, self: false, ...memberHealth(m), member: m }))
  const rank: Record<Health, number> = { down: 0, warning: 1, healthy: 2 }
  return [{ ...self, ...own, member: cluster?.enabled ? me : undefined }, ...others].sort(
    (a, b) => rank[a.health] - rank[b.health],
  )
}
