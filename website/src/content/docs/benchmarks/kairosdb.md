---
title: "Archive: KairoX and KairosDB speed comparison"
description: "Archived report, no longer updated. KairoX vs KairosDB 1.3 on the same server, Cassandra node and 4.3 million points: every query faster, up to 4.7 times. With a repeat on a smaller server and the steps to run it yourself."
template: splash
---

:::note[Archived report]
Kept so that the numbers we published in December 2026 can still be checked. It
is not updated for newer versions. Current results are in the
[79 million readings](../long-range/) and [cluster](../cluster-test-report/) reports.
:::

**Result: KairoX answered every query faster than KairosDB 1.3, up to 4.7
times faster, loaded the data 2.5 times faster, and returned the same
answers.**

**The lead depends on the machine.** On 29 December 2026 we
[repeated the test](#repeated-on-a-smaller-server) on a smaller server. KairoX
was 1.4 to 2.4 times faster with one meter, but about as fast as KairosDB on
most queries over ten meters. [Run it yourself](#repeat-it-yourself) to see what
your server does.

## Setup

| | |
|---|---|
| Server | One VM, 8 vCPU, 7.8 GB RAM, SSD. Nothing else running |
| Storage | One Cassandra 5 node, shared by both, flushed and compacted before the runs |
| Data | 4.3 million points: 10 energy meters, 10 metrics each, one month |
| Containers | [`deploy/test-server`](https://github.com/KairoX-DB/KairoX/tree/main/deploy/test-server): Cassandra 5.0.7 with a 2 GB heap and [a few tuned settings](https://github.com/KairoX-DB/KairoX/blob/main/deploy/test-server/Dockerfile.cassandra), the same for both |
| Not recorded | The CPU model and the exact KairoX commit |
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

## Repeated on a smaller server

On 29 December 2026 we followed the steps below from nothing, on a cloud virtual
machine with 4 vCPU (Intel Xeon, 2.1 GHz) and 16 GB RAM, with the released
KairoX 1.1.0. Median of 30 runs, in milliseconds, default settings.

### One meter (430,350 points)

| Query | KairoX | KairosDB | KairosDB time ÷ KairoX time |
|---|--:|--:|--:|
| Raw, 1 metric, 1 day | 5.0 | 7.4 | 1.48 |
| Raw, 1 metric, month | 49 | 69 | 1.40 |
| Raw, 10 metrics, month | 379 | 633 | 1.67 |
| Avg per hour, month | 30 | 45 | 1.50 |
| Daily max 15-min demand | 31 | 45 | 1.45 |
| Avg per hour, 5 metrics | 91 | 215 | 2.37 |
| Group by meter + feeder, daily avg | 32 | 46 | 1.44 |
| P95 per day | 32 | 49 | 1.51 |

### Ten meters (4.3 million points)

| Query | KairoX | KairosDB | KairosDB time ÷ KairoX time |
|---|--:|--:|--:|
| Raw, 1 metric, 1 day | 14 | 22 | 1.54 |
| Raw, 1 metric, month | 388 | 456 | 1.17 |
| Raw, 10 metrics, month | 4,465 | 4,705 | 1.05 |
| Avg per hour, month | 236 | 231 | 0.98 |
| Daily max 15-min demand | 235 | 228 | 0.97 |
| Avg per hour, 5 metrics | 1,086 | 1,146 | 1.06 |
| Group by meter + feeder, daily avg | 84 | 114 | 1.35 |
| P95 per day | 226 | 253 | 1.12 |

Above 1, KairoX is faster; below 1, KairosDB is. In two queries over ten meters
KairosDB was 2 to 3% faster, which is within the noise of this test.

Writing the ten meters, until every point could be read back, took 30.8 s with
KairoX and 47.7 s with KairosDB (1.6 times faster). One meter took 4.4 s and
6.8 s.

Both systems returned the same number of points in every query. KairoX 1.0.4 gave
about the same times on this machine, so 1.1.0 did not get slower. We have not
found out why the lead was larger on the 8-core server. All
numbers are in
[`tests/bench/results/2026-12-29-kairosdb-repeat.json`](https://github.com/KairoX-DB/KairoX/blob/main/tests/bench/results/2026-12-29-kairosdb-repeat.json).

## Repeat it yourself

You need a Linux machine with 8 GB of memory or more, Docker with Compose, Git
and Python 3, and nothing else on the ports 8080, 9042 and 18080. Cassandra has
no password in this setup, so use a private network.

1. **Get the code and start the three containers**: Cassandra, KairoX and
   KairosDB 1.3. This builds KairoX from source, which takes a while.

   ```sh
   git clone https://github.com/KairoX-DB/KairoX.git
   cd KairoX/deploy/test-server
   echo "HOST_IP=$(hostname -I | awk '{print $1}')" > .env
   docker compose up -d --build
   cd ../..
   ```

   Our repeat used the image of the 1.1.0 release instead of building it. To do
   that, unpack the [release zip](../../install/one-step/#step-by-step), run
   `docker load -i kairox-image*.tar*` and `docker tag kairox:1.1.0 kairox:test`,
   then `docker compose build cassandra kairosdb` and
   `docker compose up -d --no-build`.

2. **Make the data**: one meter and ten meters, the same on every machine.

   ```sh
   python3 tests/sample-data/energy_meter.py data
   python3 tests/sample-data/energy_meter.py data --meters 10
   ```

3. **Time the writes.** The script also runs the queries. Stop it with Ctrl+C
   after its two `ingest` lines, because step 4 times them properly.

   ```sh
   BENCH_PREFIX=bench1. python3 tests/bench/compare_kairosdb.py data/energy_meter_nov2026_import.csv
   BENCH_PREFIX=bench10. python3 tests/bench/compare_kairosdb.py data/energy_meter_nov2026_10m_import.csv
   ```

4. **Flush and compact Cassandra, then time the queries.** `--split` adds the
   split reads column.

   ```sh
   docker exec cassandra nodetool flush
   docker exec cassandra nodetool compact kairox
   docker exec cassandra nodetool compact kairosdb
   BENCH_PREFIX=bench1. python3 tests/bench/compare_kairosdb.py data/energy_meter_nov2026_import.csv --split --skip-ingest
   BENCH_PREFIX=bench10. python3 tests/bench/compare_kairosdb.py data/energy_meter_nov2026_10m_import.csv --split --skip-ingest
   ```

   Each run also writes its numbers to `bench-result.json`.

5. **Remove everything**, including the data:
   `cd deploy/test-server && docker compose down -v`.

The [correctness check](#correctness) is a separate test. It sent 192 requests to
a real KairosDB 1.3 and compared the answers with KairoX (more cases were added since). The cases and the
command that records them again are in
[`tests/golden`](https://github.com/KairoX-DB/KairoX/tree/main/tests/golden).

## Caveats

- The first result and the repeat differ, so quote both, with the machine.
- One small VM and one Cassandra node, and the data fits in memory.
  Clusters were not part of this comparison; see the
  [cluster test report](../cluster-test-report/) for those.
- Timings can swing about 30% between rounds. Every gap above 1.5 times
  held in every round of the first test.
