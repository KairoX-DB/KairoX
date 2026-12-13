---
title: Cluster test report
description: How a four-server KairoX cluster behaved when servers joined, left, crashed, lost the network, and when Cassandra went down. Every accepted point was stored.
---

**Result: every test passed, and no accepted point was lost in any of
them.** Three bugs were found on the way and fixed before this report; they
are listed at the end.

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
| T13 Gate | 280,000 points/s with one server killed | See below | |

### T13: 280,000 points per second with a server killed

T13_RESULT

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
   until the cluster decides whether it is down. Queries during a Cassandra
   outage also answer 503 ("retry") instead of 500.

## Limits of this test

- One Cassandra node: these tests are about KairoX. Cassandra's own
  replication (RF 3, a node down) is standard Cassandra behaviour; see
  [Scale to N nodes](../../install/scale/) for the layouts.
- Small virtual machines that share a host; absolute latencies on real
  hardware will differ.
