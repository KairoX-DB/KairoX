---
title: Engine benchmark baselines
description: Micro-benchmarks for ingest, the write-ahead log, Cassandra writes and in-memory aggregation, used to catch slowdowns between changes.
template: splash
---

Reference numbers to compare future changes against. Run them yourself
with `cargo bench -p kairox-benches --benches` (add
`KAIROX_TEST_CASSANDRA=127.0.0.1:9042` for the Cassandra rows). A change
that makes a row more than about 10% slower needs a reason in its PR.

Machine: AMD Ryzen 9 7940HS (8 cores, 16 threads), NVMe SSD, Ubuntu on
WSL 2, Rust 1.100, single-node Cassandra 5.0.7 with a 1 GiB heap on the same
machine. Recorded 2026-12-10. Criterion reports the middle of its
confidence interval.

## Ingest

| Benchmark | Result |
|---|---|
| Parse a 10,000-point JSON write body | 556 µs (18 M points/s) |
| `POST /api/v1/datapoints`, 1,000 points, no auth | 224 µs (4.46 M points/s) |
| Same, with a Bearer API key | 228 µs (4.38 M points/s) |
| Same, with Basic auth (cached Argon2 check) | 249 µs (4.01 M points/s) |

Authentication costs about 2% on a 1,000-point write.

A key under an ingest rate limit (`rest_write_1k_points/authenticated_bearer_rate_limited`,
ADR 0020) costs the same as a plain Bearer key, within noise: on a shared
4-CPU dev VM (2026-12-14) the Bearer rows measured 205 to 211 µs before the
limits were added and 205 to 211 µs after, the rate-limited key 208 µs.
With no limit set at all the check is one atomic load.

## Write-ahead log (append + fsync, group commit)

| Writers × 1,000-point batches | Points/s |
|---|---|
| 1 | 195,000 to 268,000 |
| 8 | 870,000 to 1,080,000 |
| 32 | 2.1 M to 3.8 M |

The range is two runs; fsync time on WSL 2 varies.

## Cassandra (single local node)

| Benchmark | Points/s |
|---|---|
| Direct write, 1,000 series × 1,000 points | 509,000 |
| Through the WAL, acknowledged to the client | 4.68 M |
| Through the WAL, until flushed into Cassandra | 503,000 |

Clients get their acknowledgement after the WAL, so a write burst is
absorbed at WAL speed and drained into Cassandra in the background.

## Long ranges from Cassandra

A four-year query over 79 million readings has its own report, with the steps to
repeat it: [79 million readings and Beast mode](../long-range/).

That late, corrected and deleted readings reach the roll-ups has a report too:
[late values in roll-ups](../late-rollups/). So has the check of
[arrays, mixed types and type locks](../data-types/).

So does using a deleted metric again:
[deleted metrics in a cluster](../deleted-metric/).

## Queries (in memory, aggregation only)

| Benchmark | Time | Points/s |
|---|---|---|
| `sum`, 1-minute buckets, 100,000 points | 239 µs | 419 M |
| `avg`, 1-month buckets in a time zone | 222 µs | 451 M |
| `percentile`, 1-hour buckets | 868 µs | 115 M |
| `rate` | 704 µs | 142 M |
