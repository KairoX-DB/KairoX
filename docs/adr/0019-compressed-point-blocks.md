# 0019. Compressed point blocks (Gorilla) and migration of stored data

- Status: Accepted
- Date: 2026-12-14

## Context

The Cassandra backend stores one clustering row per point
(`points ((series_id, row_time), ts) -> v`). Overwrites and deletes are
exact and cheap, but every point costs a timestamp, a 9 to 17 byte value
and Cassandra's per-row overhead: about 8 bytes a point on disk after
Cassandra's LZ4 for a typical 1 Hz sensor. A historian keeps years of such
data. The plan asked for compressed blocks, with existing data migrated in
the background while writes continue, and the old row read path kept.

## Decision

**Format.** One block holds the points of one series in one hour, in time
order (`kairox_storage_cassandra::blocks`):

- timestamps as delta-of-delta in variable-width buckets (Gorilla);
- longs as delta-of-delta; doubles as Gorilla XOR with the previous value
  (leading/trailing-zero window), bit-exact for NaN payloads, infinities
  and -0.0;
- quality codes only when a point in the block is not good (1 bit a point
  when unchanged); server timestamps only when present (offset to the
  source timestamp);
- a version byte, so the format can change later.

Only hours whose points are all longs or all doubles are packed. Booleans,
text, hours mixing longs and doubles, and hours with more than 500,000
points stay rows: they are rare in historian data and text does not
compress this way. Decoding validates everything and returns an error,
never panics (fuzzed by corruption tests).

**Table.** `point_blocks ((series_id, row_time), block_start) -> data`,
in the same three-week partitions as `points`. An hour divides the
partition width, so a block never crosses a partition; at 1 Hz a block is a
few KB, a comfortable cell size. Fixed hour keys make every block write a
single-row overwrite: no batches, no Cassandra batch size limits.

**Reads.** Each read piece queries the rows and the blocks of its range
side by side and merges them; a row wins over a block point with the same
timestamp, since rows are always the newer data. Data that was never
packed is read exactly as before. Writes are unchanged: always rows.

**Packing** is a background job, `pack_blocks` (admin; metrics or
patterns, `min_age_hours` default 24, dry run, progress per series,
cancellable, schedulable daily). For each series and partition it streams
the rows of closed hours and, per hour: reads the existing block, merges
(rows win), writes the block, reads it back, then deletes the rows it
replaced. Correctness under concurrent writes and deletes rests on
Cassandra write times, not locks:

- the job notes `t_read` before reading a partition; the block is written
  with write time `t_read`, so any delete issued later shadows it;
- block statements in deletes use the deleting node's clock, and
  `delete_range` / `delete_series_ranges` rewrite or delete the blocks they
  touch; `delete_metric` drops block partitions with a tombstone, so a
  metric deleted while being packed does not come back;
- after writing, the job reads the block back at `LOCAL_QUORUM`; if a
  delete changed it meanwhile, the rows are left alone and the hour waits
  for the next run;
- rows are deleted with write time `t_read - 60 s`, so a write into the
  hour after the read began survives (and wins on read). The margin covers
  clock skew; rows it spares are duplicates that the next run packs.

A job cut short leaves every hour either as rows or as a complete block
(possibly with duplicate rows): nothing is ever missing. Only one pack job
runs in the cluster at a time (a two-minute lease in storage, renewed while
it runs), because two packers on one hour could overwrite each other's
block.

**Measured on a sample** (10 series, 2 days at 1 Hz: smooth temperatures
with two decimals, counters, step setpoints; 1.73 million points; one
Cassandra 5.0.7 node, default LZ4 table compression):

| | Rows | Blocks |
|---|---|---|
| Encoded size (job summary) | 29.4 MB (17 B a point) | 3.2 MB (1.9 B a point) |
| On disk after flush and compaction | 13.7 MB (7.9 B a point) | 1.16 MB (0.67 B a point) + 14 KB of row tombstones |

About 12x less disk on this sample; the mixed sample in
`tests/blocks.rs` (NaN, infinities, bad quality, server timestamps) packs
13x by encoded size. Noisy full-precision doubles will compress less,
since their low mantissa bits do not repeat. Packing the 1.73 million
points took under 7 s unthrottled.

## Consequences

- Disk drops by roughly an order of magnitude for typical sensor history;
  long-range raw reads move fewer bytes. The row tombstones the job leaves
  are freed by compaction after `gc_grace_seconds`, as with any delete.
- Every read piece issues one more (usually empty) query until data is
  packed; it runs side by side with the row query.
- Text and boolean series do not shrink.
- Packing reads quorum and writes through a clock-based protocol: KairoX
  nodes and Cassandra must keep their clocks within a minute (NTP), which
  the cluster already assumes. Skew beyond that during a pack could lose a
  write made into the hour being packed at that moment.
- A delete running on one node while the pack job rewrites the same hour
  on another resolves in favour of the delete (the hour is packed later).
- With `create_schema = false`, create `point_blocks` (DDL in
  `kairox_storage_cassandra::create_schema`) before upgrading.
- Postgres or other backends do not implement `BlockPacking`; the job is
  refused there with a clear message.
