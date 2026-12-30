# 0027. Keep confirmed points in the write-ahead log for a while (amends 0007, 0018)

- Status: Accepted
- Date: 2026-12-30

## Context

The write-ahead log dropped a point as soon as Cassandra confirmed it.
Cassandra confirms a write before its own commit log is on disk
(`commitlog_sync: periodic`, the default). When its process is killed, it
loses what it confirmed in about the last 0.1 second; from its settings, a
power cut can take up to 15 seconds (1.5 times `commitlog_sync_period`).
With more than one copy the other servers still have the points. With one
copy they were gone, although the sender had been told they were saved.

## Decision

- A confirmed record stays in the log for `wal.confirm_hold_secs` (default
  1, 0 turns this off). 1 second is ten times what a killed Cassandra lost in
  our tests. The project owner chose it over 10 seconds, which would also
  cover a power cut (measured: nothing lost in 4 simulated cuts, against up
  to 7 seconds of points in 3 of 4 cuts with 1 second).
- KairoX asks each Cassandra node ten times per hold time (at most every
  20 ms, at least every 2 seconds) for its start number
  (`gossip_generation` in `system.local`, higher after each start). A record
  leaves the log once every node has answered with an unchanged number that
  long after the confirmation. While a node is away, nothing is dropped.
- When a number changed, the records still held count as not written again:
  queries take them from memory, the caches of index entries are cleared, and
  the flusher writes them once more in log order. Writing a point twice is
  harmless, the same row is overwritten.
- Records confirmed but not dropped are also written again when KairoX
  starts. With a hold of 10 seconds or more, this covers a power cut that takes
  both down.
- At most 512 MiB, or a quarter of the log's disk budget, is kept this way.
  Beyond it the oldest go first, so a node that stays away for days does not
  fill the disk.
- A delete lets go of the held records that overlap its time range, so a
  restart cannot bring deleted points back.

## Alternatives

- `commitlog_sync: batch` in Cassandra: every write waits for the disk, which
  is expensive on hard disks, and it is not our setting to make on clusters we
  do not manage.
- Reading points back before dropping them (the events add-on does this): it
  would double the work at high ingest rates.
- Answering the sender later, 0.5 or 1 second after Cassandra confirmed: one
  sender managed 1 or 2 inserts a second instead of 1,000, and readings were
  still lost, because nothing writes them again.
- Only waiting, without noticing restarts: the points would still be dropped
  after the wait, although Cassandra had lost them.

## Consequences

- The log holds about one second of points more. Senders wait no longer.
- After a delete on one KairoX server, another server can bring back points it
  wrote less than the hold time earlier, if a restart follows within that time.
- In a cluster every KairoX server needs this version: they share the points.
- With Kafka ingest, points go to Cassandra without this log, so this does not
  cover them.
- It does not replace a second copy: a dead disk still loses its data.
