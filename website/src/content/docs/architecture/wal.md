---
title: Write-ahead log
description: "How KairoX's write-ahead log acknowledges, buffers and replays writes, so no point is lost while Cassandra is down."
---

Every node that accepts writes keeps a binary write-ahead log (WAL) on local
disk. It is why KairoX can promise not to drop data when Cassandra is slow or
unavailable.

## Format

- Segment files of 64 MiB (`[wal] segment_bytes`)
- A CRC32 on every record; a torn tail after a crash is detected and
  repaired on start
- A checkpoint records what has reached the backend; finished segments are
  deleted

## Acknowledgement

Writers are grouped: many concurrent requests share one fsync (group commit),
so durability costs little throughput. With `sync = "fsync"` (the default) a
client's `204` means the data is on disk. `sync = "os"` acknowledges after the
write reaches the OS, which is faster but can lose the last moments on power
loss.

## Flushing

A background flusher tails the WAL and writes to the backend in batches of up
to 20,000 points.

## Queries see unflushed points

Records not yet in Cassandra stay decoded in memory (up to
`tail_max_points`, 1,000,000 by default, about 100 bytes each). Every query
merges them with what Cassandra returns, the log winning for the same series
and timestamp, so a point is visible as soon as its write is acknowledged,
also while Cassandra is behind or its write datacenter is down. Past the
limit the oldest records leave memory first and appear once flushed
(`kairox_wal_tail_complete` is 0 meanwhile). In a cluster only the answering
server's own log is merged.

When Cassandra cannot be read at all, a query is still answered from the
log alone, with the response header `X-KairoX-Partial: storage-unavailable`;
the Query explorer shows a warning that older points are missing. Partial
answers are not kept in the query cache. With `tail_max_points = 0` such
queries fail with 503 as before.

## When Cassandra is down

1. Writes fail, and a **circuit breaker** backs off (up to 10 seconds between
   attempts) instead of hammering the cluster.
2. The WAL keeps accepting writes up to `max_bytes` (10 GiB by default).
3. When the budget is used up, the node answers **`503`**. Clients slow down; nothing is silently dropped.
4. When Cassandra returns, the WAL is **replayed oldest first**, optionally
   capped by `replay_points_per_sec` so catch-up does not overload the
   cluster. Up to `flush_concurrency` chunks (default 8) are written at
   once and acknowledged in log order, so a crash replays from the oldest
   unwritten chunk.

## When Cassandra crashes

Cassandra answers "saved" a moment before a point is safe on its own disk. If
it crashes in that moment, the point is gone from Cassandra. So KairoX keeps
every point in the WAL for one more second (`confirm_hold_secs`) after
Cassandra confirmed it. The sender does not wait for this: it got its answer
as soon as the point was in the WAL.

For example, with one copy of the data:

| Time | What happens |
|---|---|
| 10:00:00.00 | A reading arrives. KairoX puts it in the WAL and answers the sender. |
| 10:00:00.01 | Cassandra says it is saved. KairoX keeps it in the WAL. |
| 10:00:00.05 | Cassandra crashes and forgets the reading. |
| 10:00:40 | Cassandra is back. KairoX sees that it restarted and writes the reading again. |

**Power cuts.** Cassandra puts its own log on the disk only every 10 seconds.
With one copy of the data, a power cut can therefore lose up to about 9 seconds
of points with the default of 1 second. Set `confirm_hold_secs = 10` to cover
that too; it costs a little disk space and no speed. The
[crash test report](../../benchmarks/crash-test/) has the measurements.

In a cluster, servers share incoming points, so every KairoX server needs a
version that does this.

While a Cassandra server is away, nothing is dropped from the WAL, up to
512 MiB or a quarter of `max_bytes`. This does not replace a second copy: if a
server's disk dies, only another copy has its data. Points that arrive through
Kafka do not pass through the WAL, so this does not cover them.

## Dead letters

A batch that the backend keeps rejecting while otherwise healthy (for example
a value it cannot store) is moved to `<wal dir>/dead-letter/` so it does not
stall everything behind it.

## Sizing

Budget for the longest Cassandra outage you want to ride out:

```
max_bytes ≈ points per second × bytes per point × outage seconds
```

The WAL must be on a local disk, not NFS. On its own it does not survive the
loss of that disk; in a cluster, replication to a peer covers that (below),
and the optional Kafka tier is the strongest answer.

## Replication to a peer

In a cluster each server copies its WAL to one other server (`[cluster]
replicate_wal`, on by default) over the authenticated cluster port. The peer
is chosen from the live servers by rendezvous hashing, so every server agrees
which server holds whose copy. A sender tails the log like the flusher and
sends records in order; with `replication_ack = "peer"` (default) a write is
confirmed only when the copy is on the peer's disk too, with `"local"` after
the local fsync. A peer that does not answer within 2 seconds stops holding
writes up until it answers again.

The peer keeps the copies in `<data dir>/wal-replicas/` and drops them as the
origin reports what it has flushed. When the origin is declared dead (or
comes back with an empty log), the peer writes the unflushed records into
Cassandra through its own WAL, once, and deletes the copy. See
[ADR 0018](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0018-wal-peer-replication.md).
