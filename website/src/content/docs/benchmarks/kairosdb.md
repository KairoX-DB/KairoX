---
title: KairoX vs KairosDB
description: Round 2 of the side-by-side benchmark, December 2026. KairoX and KairosDB 1.3 on the same server, the same Cassandra node and the same 4.3 million points.
template: splash
---

**Result: KairoX answered every query faster than KairosDB 1.3, up to 4.7
times faster, loaded the data 2.5 times faster, and returned the same
answers.**

## Setup

| | |
|---|---|
| Server | One VM, 8 vCPU, 7.8 GB RAM, SSD. Nothing else running |
| Storage | One Cassandra 5 node, shared by both, flushed and compacted before the runs |
| Data | 4.3 million points: 10 energy meters, 10 metrics each, one month |
| Method | The same query JSON to `/api/v1/datapoints/query` on each, taking turns run by run. Median of 30 runs after 3 warm-ups |

The driver is [`tests/bench/compare_kairosdb.py`](https://github.com/KairoX-DB/KairoX/blob/main/tests/bench/compare_kairosdb.py).

## Queries

Median of 30 runs, in milliseconds. Lower is better. "Split reads" is
KairoX with the opt-in split reads setting, which reads one long series in
parallel pieces; "Faster" compares default
KairoX with KairosDB.

### One meter

| Query | KairoX | + split reads | KairosDB | Faster |
|---|--:|--:|--:|--:|
| Raw, 1 metric, 1 day | 11 | 9 | 17 | 1.6× |
| Raw, 1 metric, month | 158 | 133 | 231 | 1.5× |
| Raw, 10 metrics, month | 614 | 709 | 2,868 | 4.7× |
| Avg per hour, month | 158 | 84 | 211 | 1.3× |
| Daily max 15-min demand | 200 | 102 | 216 | 1.1× |
| Avg per hour, 5 metrics | 183 | 214 | 760 | 4.2× |
| Group by tag, daily avg | 124 | 85 | 161 | 1.3× |
| P95 per day | 148 | 91 | 219 | 1.5× |

### Ten meters

| Query | KairoX | + split reads | KairosDB | Faster |
|---|--:|--:|--:|--:|
| Raw, 1 metric, 1 day | 53 | 52 | 71 | 1.3× |
| Raw, 1 metric, month | 656 | 712 | 1,071 | 1.6× |
| Raw, 10 metrics, month (4.3M points) | 8,308 | 8,775 | 12,988 | 1.6× |
| Avg per hour, month | 358 | 405 | 484 | 1.4× |
| Daily max 15-min demand | 331 | 374 | 466 | 1.4× |
| Avg per hour, 5 metrics | 1,991 | 2,109 | 3,187 | 1.6× |
| Group by meter + feeder, daily avg | 186 | 168 | 276 | 1.5× |
| P95 per day | 354 | 376 | 513 | 1.5× |

## Writes

Seconds until every one of the 4.3 million points can be read back.

| | Time | Rate |
|---|--:|--:|
| KairoX | 57.5 s | about 75,000 points/s |
| KairosDB | 145.5 s | about 30,000 points/s |

KairoX was 2.5 times faster. An earlier run with 430,350 points took 7.8 s
against 21.7 s (2.8 times).

## Correctness

All 192 comparison cases returned the same point counts and the same
values. The one difference is percentiles: KairosDB samples (a 1,028-value
reservoir), so its answer changes from run to run, while KairoX is exact.
The same P95 asked three times:

| | Run 1 | Run 2 | Run 3 |
|---|--:|--:|--:|
| KairoX (exact) | 232.28995 | 232.28995 | 232.28995 |
| KairosDB (sampled) | 232.285 | 232.279 | 232.309 |

## Caveats

- One small VM and one Cassandra node, and the data fits in memory.
  Clusters were not part of this comparison; see the
  [cluster test report](../cluster-test-report/) for those.
- Timings can swing about 30% between rounds. Every gap above 1.5 times
  held in every round.
