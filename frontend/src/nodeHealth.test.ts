import { describe, expect, it } from 'vitest'
import type { ClusterMember, ClusterView } from './api/client.ts'
import { nodeHealth, parseStatus } from './nodeHealth.ts'

const OK = ['Datastore-Query: OK (Cassandra 5.0.9, keyspace kairox)', 'WAL: OK (backlog 0 records)'].map(parseStatus)
const BUFFERING = [parseStatus('Datastore-Query: FAIL (timeout)'), parseStatus('WAL: BUFFERING (backlog 9 records)')]

const member = (id: string, o: { alive?: boolean; leaving?: boolean; storage_ok?: boolean } = {}) =>
  ({
    id,
    alive: o.alive ?? true,
    leaving: o.leaving ?? false,
    stats: { storage_ok: o.storage_ok ?? true },
  }) as ClusterMember
const view = (enabled: boolean, ...members: ClusterMember[]) =>
  ({ enabled, node_id: members[0].id, members }) as ClusterView
const healths = (n: ReturnType<typeof nodeHealth>) => n.map((x) => x.health)

describe('nodeHealth', () => {
  it('counts a single server once, however many checks it has', () => {
    const nodes = nodeHealth(OK, false, view(false, member('local')))
    expect(nodes).toEqual([{ id: 'This node', self: true, health: 'healthy', state: 'Running' }])
  })

  it('knows this server without the cluster view', () => {
    expect(healths(nodeHealth(OK, false))).toEqual(['healthy'])
  })

  it('gives one warning when several checks of one server fail', () => {
    expect(healths(nodeHealth(BUFFERING, false, view(false, member('local'))))).toEqual(['warning'])
  })

  it('counts every server of a cluster, the ones with a problem first', () => {
    const v = view(
      true,
      member('n1'),
      member('n2'),
      member('n3', { storage_ok: false }),
      member('n4', { leaving: true }),
      member('n5', { alive: false, storage_ok: false }),
      member('n6', { alive: false, leaving: true }),
    )
    const nodes = nodeHealth(OK, false, v)
    expect(healths(nodes)).toEqual(['down', 'down', 'warning', 'warning', 'healthy', 'healthy'])
    expect(nodes[4]).toMatchObject({ id: 'n1', self: true })
    expect(nodes.map((n) => n.member?.id)).toEqual(['n5', 'n6', 'n3', 'n4', 'n1', 'n2'])
  })

  it('lists only this server, as down, when it does not answer', () => {
    expect(healths(nodeHealth(OK, true, view(true, member('n1'), member('n2'))))).toEqual(['down'])
  })
})

describe('parseStatus', () => {
  it('reads name, state and detail', () => {
    expect(OK[0]).toEqual({ name: 'Storage', ok: true, state: 'Healthy', detail: 'Cassandra 5.0.9, keyspace kairox' })
    expect(BUFFERING[1]).toMatchObject({ name: 'WAL', ok: false, state: 'BUFFERING' })
  })

  it('does not warn about a log copy with no other server to go to', () => {
    expect(parseStatus('WAL replication: no peer (no other node)')).toMatchObject({ ok: true, state: 'No peer' })
  })
})
