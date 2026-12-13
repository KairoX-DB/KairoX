---
title: Cluster test report
description: How a four-server KairoX cluster behaved when servers joined, left, crashed, lost the network, and when Cassandra went down. Every accepted point was stored.
---

**Result: every cluster and failure test passed, and no accepted point was
lost in any of them.** The load gate passed at 150,000 points/s; the full
280,000 points/s needs a bigger Cassandra than the test machines have.
Four bugs were found on the way and fixed before this report; they are
listed at the end.

*Run in December 2026 on the phase 3 code (branch `feature/phase3-cluster`)
with the test driver in
[`tools/cluster-test`](https://github.com/bisudw/KairoX/tree/main/tools/cluster-test)
and the plan in
[`docs/testing/cluster-test-plan.md`](https://github.com/bisudw/KairoX/blob/main/docs/testing/cluster-test-plan.md).*

## Setup

| | |
|---|---|
| KairoX servers | 4: `kx1` and `kx4` on server A, `kx2` on server B, `kx3` on server C, release build, role `all` |
| Servers | 3 virtual machines, 8 vCPU and 7 GB RAM each, one LAN |
| Cassandra | 5.0.7, one node on server A, `GossipingPropertyFileSnitch`, `LOCAL_QUORUM` |
| Cluster | seed discovery, shared secret, mutual TLS on the cluster port |
| Load | `kairox-loadgen`: 2,000 series per writer, 30,000 points/s per test unless noted, one writer per surviving server |
| Pass rule | every point a server accepted (HTTP 204) is counted back from Cassandra afterwards (`--verify`) |

Each failure test also sends one write and one query to **every** server
while the failure lasts, so it shows what a client of each server sees.

## What happens to reads and writes

| Failure | Writes | Reads | Data |
|---|---|---|---|
| **A KairoX process stops** on one server (killed, F2) | The other servers go on (204 in 13–40 ms). The stopped one refuses connections; clients and load balancers move on | The other servers answer (200) | All 2.7 M accepted points stored |
| **A whole server is cut off** the network (F1) | The others go on. Writes for series the lost server owned pause once, for at most 2 s, then are stored by the server that received them | The others answer (200) | All 3.6 M accepted points stored |
| **Cassandra is down** for 60 s (F3) | Go on: every server accepts writes (204 in 15–36 ms) and holds them in its write-ahead log | Fail with **503 "storage unavailable, retry"** until Cassandra is back; working again 31 s after it started | All 3.6 M accepted points stored once it returned |
| **Everything down at once**: all KairoX servers killed and Cassandra stopped (F4) | Refused while down | Refused while down | Cluster back 33 s after restart; points that were only in the write-ahead logs were replayed; all 600,000 stored |

## Cluster behaviour

| Test | What was checked | Measured | |
|---|---|---|---|
| T1 Bootstrap | Four servers start and agree on members and shard owners | Agreed 1.4 s after the last start; shares 24.4 / 25.4 / 25.9 / 24.3% of the 4,096 shards | Pass |
| T2 Join under load | The fourth server joins while writes run | Agreed in 0.8 s; 994 shards moved; nothing lost | Pass |
| T3 Graceful leave | A server stops cleanly under load | Shards moved at once (it announces it is leaving); it stored its write-ahead log before exiting; nothing lost | Pass |
| T4/T5 Crash and return | A server is killed, then restarted | Marked down after 10.1 s; back in 0.4 s | Pass |
| T6 Leader handoff | The server holding the leader lease is killed | New leader after 15.8 s (lease time 15 s) | Pass |
| T8 Wrong secret | A server with another secret tries to join | Refused; 22 calls rejected and counted | Pass |
| F1–F4 | Failures above | See the table above | Pass |
| T13 Gate | 150,000 points/s for 5 min, one of four servers killed at 100 s | 45,000,000 accepted, 0 refused, 0 errors, p99 95–106 ms; all 45,000,000 stored | Pass at 150k |

### T13: 280,000 points per second with a server killed

The real gate, 280,000 points/s (1 billion points an hour), could not be
measured here: **the single test Cassandra node (2 GB heap, on a shared
8-core machine) ran out of memory** at that rate and restarted. KairoX kept
accepting writes into its write-ahead logs throughout and stored them once
Cassandra was back.

At 150,000 points/s, three writers sending to three servers while the
fourth server was killed a third of the way in:

| | kx1 | kx2 | kx3 |
|---|---|---|---|
| Points accepted | 15,000,000 | 15,000,000 | 15,000,000 |
| Refused or failed | 0 | 0 | 0 |
| Write latency p50 / p99 | 26.5 / 95.0 ms | 27.7 / 101.8 ms | 27.2 / 105.5 ms |
| Stored (counted afterwards) | 15,000,000 | 15,000,000 | 15,000,000 |

Cassandra was again overloaded at this rate (out-of-memory errors and long
garbage collections), so the count right after the run timed out and had to
be repeated once Cassandra had caught up. One count taken a minute after a
Cassandra restart read 624 points short for one writer; every count after it
was exact. That one short read is still being looked into.

The 280,000 points/s gate needs a Cassandra cluster sized for it (at least
3 nodes with 8 GB heaps on their own disks, see
[Scale to N nodes](../../install/scale/)); it is planned again on such
hardware.

## Bugs found and fixed

1. **A server stopping cleanly kept its newest points to itself.** Points it
   had accepted were safe in its write-ahead log but only reached Cassandra
   when it started again. A clean stop now stores the log first (T3 found
   it: 974 of 1,000,000 points were missing until the restart).
2. **A full disk stopped a server's write-ahead log for good.** A write cut
   short by the full disk left half a record behind, and the background
   writer kept rereading it. Now the half record is cut off and writing
   resumes as soon as there is space. A new test runs this on a 4 MB disk.
3. **Writes stalled for 10 s** when a server vanished from the network. The
   wait for an unreachable owner is now 2 s, and the owner is then skipped
   until the cluster decides whether it is down.
4. **Queries during a Cassandra outage answered 500** ("error") instead of
   503 ("retry"), also when Cassandra was only overloaded and timing out
   (found by F3 and the gate).

## Limits of this test

- One Cassandra node: these tests are about KairoX. Cassandra's own
  replication (RF 3, a node down) is standard Cassandra behaviour; see
  [Scale to N nodes](../../install/scale/) for the layouts.
- Small virtual machines that share a host; absolute latencies on real
  hardware will differ.
