# 0018. WAL peer replication and unflushed tails in queries (amends 0007, 0016)

- Status: Accepted
- Date: 2026-12-13

## Context

Every ingest node acknowledges a write once it is in its local write-ahead
log (ADR 0007). While Cassandra is slow or down the log can hold minutes
or hours of data that exists nowhere else. A node that dies with its disk
(a lost VM, a failed volume) loses that data. Kafka (ADR 0015) solves this
but is one more system to run; the plan asked for a lighter answer that
works with exactly one KairoX and one Cassandra per server.

Queries read Cassandra only, so points still in a log were invisible
until flushed (normally milliseconds, longer while Cassandra is behind).

## Decision

**Replication.**

- With `[cluster] replicate_wal = true` (the default once a cluster is on;
  a single node has no peer and nothing changes), each node copies its log
  to one peer over the existing authenticated cluster port (new call
  `Replicate` in `proto/kairox/cluster/v1`).
- The peer of node `o` is the live shard owner `n != o` with the highest
  rendezvous score `xxh3(o, n)`. Every node computes the same answer from
  the gossip view, and losing a node only moves the copies it held.
- A sender task tails the local log (like the flusher) and sends records in
  LSN order, up to 4 MiB per call, together with how far the node has
  flushed into Cassandra. When the peer changes it starts again from the
  first unflushed record, so a new peer holds everything that matters.
- `replication_ack`: `peer` (default) acknowledges a write once the copy
  is on the peer's disk too; `local` acknowledges after the local fsync and
  lets the copy follow. When the peer does not answer within 2 seconds the
  write is acknowledged anyway and later writes stop waiting until the peer
  answers again: a lost peer stalls writes once, as with forwarding
  (ADR 0016). No peer (a lone node) means no waiting.
- The peer keeps copies in `<data_dir>/wal-replicas/<hex node id>/`, as a
  `kairox-wal` log of its own (CRC, fsync before answering). One copy record
  holds the records of one call. Records already flushed by the origin are
  dropped as the origin reports progress (also sent once a second when
  idle).
- **Replay.** When gossip declares the origin dead, the peer renames the
  copy to `*.replay`, writes every record above the origin's last flushed
  position through its own write path (its WAL, then Cassandra; not
  compressed again), and deletes the copy. A crash during replay replays it
  again at start. If the origin comes back with an empty log (its flushed
  position went backwards: a new disk), the old copy is replayed too.
  Writes are idempotent (same series and timestamp overwrite), so a record
  that reaches Cassandra twice, from the origin's own log after a restart
  and from the copy, is stored once.
- A copy whose origin is alive but now sends to another peer is dropped
  after 60 seconds (the origin still has its own log).
- Metrics: `kairox_wal_replication_lag_records`, `kairox_wal_replication_up`,
  `kairox_wal_replicated_bytes_total`, `..._records_total`, `..._errors_total`,
  `..._timeouts_total` on the sender; `kairox_wal_copies_bytes`,
  `kairox_wal_copies_received_*`, `kairox_wal_copies_replayed_points_total`,
  `kairox_wal_copies_replays_total` on the peer. The Cluster page shows each
  server's peer, its lag and the copies it holds.

**Unflushed tails in queries.**

- `BufferedStore` keeps the decoded records it has not flushed yet in
  memory (up to `wal.tail_max_points`, default 1,000,000) and merges them
  into `scan`, `series` and the name lists: a query sees a point as soon
  as its write is acknowledged. The tail is taken before Cassandra is read,
  so a point flushed in between is found in one of the two; for the same
  series and timestamp the tail wins (it is the newer write).
- Beyond the limit the oldest records leave memory first; those points
  appear once flushed, as before (`kairox_wal_tail_points`,
  `kairox_wal_tail_complete`).
- Only the answering node's own tail is merged. With forwarding on, a
  series' points live in its owner's log; a query on another node does not
  see that owner's unflushed points. Querying through any ingest node that
  owns the series, or a cluster without forwarding, sees them. Fetching
  tails from every owner on each query is left for later: it costs one
  call per owner per query and the gap is normally milliseconds.

## Consequences

- A node's unflushed writes survive the loss of that node with its disk,
  as long as its peer survives. Losing a node and its peer together, within
  one replication delay, still loses unflushed data; Kafka remains the
  answer for stronger guarantees.
- Network traffic between nodes roughly doubles for ingest (forwarding plus
  the copy); peer acknowledgement adds one round trip on the local network.
- A record replayed from a copy can overwrite a later delete of the same
  points made between the origin's death and the replay; the window is
  `dead_after_ms` plus about one second of progress reports.
- The disk of a peer holds up to one other node's backlog; it is not
  counted against that peer's own `wal.max_bytes`.
- The memory tail costs about 100 bytes per unflushed point, bounded by
  `wal.tail_max_points`.
