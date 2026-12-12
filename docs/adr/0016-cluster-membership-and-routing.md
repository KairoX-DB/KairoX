# 0016. Cluster membership and write routing over gRPC (amends 0007)

- Status: Accepted
- Date: 2026-12-12

## Context

ADR 0007 chose gossip with the `chitchat` library, discovery by seeds, DNS,
Kubernetes or mDNS, 4,096 rendezvous-hashed shards and gRPC forwarding.
Building it showed three problems:

- `chitchat` speaks plain UDP, and its message encoding is private to the
  crate, so its traffic cannot be authenticated or encrypted. Anyone who can
  reach the port could join the cluster or forge member state.
- Kubernetes discovery by label selector needs API access (a service
  account and RBAC) on every pod. A headless Service gives the same list by
  plain DNS.
- Nodes need a leader for roll-ups and schedules (until now set by hand with
  `run_rollups` and `run_schedules` on one node).

## Decision

- **Membership by push-pull gossip over the node-to-node gRPC API**
  (`proto/kairox/cluster/v1`, service `Cluster`, port 8091). Each round a
  node sends its member table to up to three peers (plus a seed now and then
  and a dead member every fifth round) and merges the reply. The newest
  `(generation, heartbeat)` wins; a member is down after `dead_after_ms`
  without a rising heartbeat and forgotten after an hour.
- **One port, one secret, optional mutual TLS.** Every call carries the
  cluster secret (`x-kairox-cluster`, compared in constant time) and the
  cluster id. With `[cluster.tls]`, both sides present certificates signed by
  the cluster CA. The node warns at start when the port is not on loopback
  and has no TLS.
- **Discovery**: `seeds` (names looked up again each time), `dns` (one name
  with an address record per node), `kubernetes` (a headless Service, read as
  `<service>.<namespace>.svc.cluster.local`), `mdns` (`_kairox._tcp.local.`,
  with the cluster id in a TXT record). The Cassandra registry fallback of
  ADR 0007 is not built; seeds cover it.
- **Shards**: `xxh3(metric, sorted tags)` mod 4,096; rendezvous hashing over
  live ingest and `all` nodes that are not leaving. `Api::ingest` splits each
  request by owner and forwards foreign batches (encoded with the WAL codec)
  to their owner, which writes them through its own WAL. If the owner cannot
  be reached within 2 seconds the points are written locally (no loss; a
  point stored twice is the same Cassandra row) and the owner is skipped for
  `dead_after_ms`, so a lost server stalls writes once. A node that shuts down announces `leaving` first, so
  its shards move at once.
- **Leader**: one lease row in Cassandra (`leases`, lightweight transaction
  at SERIAL, TTL 15 s), renewed every 5 s. A node trusts its leadership for
  two thirds of the TTL counted from the request. Roll-ups and scheduled jobs
  run on the leader only.
- **Roles**: `ingest` and `all` own shards; `query` nodes own none and
  forward every write; only `coordinator` and `all` nodes run roll-ups.
- **Reads**: queries read Cassandra directly, from `read_datacenter` at
  `read_consistency` (`local_quorum` or `local_one`).

## Consequences

- No new port or protocol beyond gRPC, and the cluster port can be
  encrypted and authenticated end to end.
- Gossip over TCP costs a connection per peer; fine for the tens of nodes
  this targets.
- Query nodes do not yet read unflushed WAL tails from ingest nodes, so a
  query can miss points still in an ingest node's WAL while Cassandra is
  down or behind. Planned for phase 4 together with WAL peer replication.
- Rendezvous hashing has no manual shard moves; draining a node means
  stopping it (it leaves gracefully).
- A cluster needs a shared backend: cluster mode refuses the memory backend.
