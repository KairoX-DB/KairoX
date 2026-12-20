---
title: Cluster test report
description: How a KairoX cluster behaved when servers joined, left, crashed, lost the network, and when Cassandra went down, and the 280,000 points/s gate on three servers. Every accepted point was stored.
template: splash
---

**Result: every cluster and failure test passed, and no accepted point was
lost in any of them.** The load gate passed at the full 280,000 points/s
(1 billion points an hour) for 30 minutes on three servers with a 3-node
Cassandra, one server killed a third of the way in: 504,000,000 points
accepted, none refused, all 504,000,000 stored. Six bugs were found on the
way and fixed before this report; they are listed at the end.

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
| T13 Gate (small) | 150,000 points/s for 5 min, one of four servers killed at 100 s, one Cassandra node | 45,000,000 accepted, 0 refused, 0 errors, p99 95–106 ms; all 45,000,000 stored | Pass |
| T13 Gate | 280,000 points/s for 30 min, one of three servers killed at 10 min, 3-node Cassandra | 504,000,000 accepted, 0 refused, 0 errors, p99 673–699 ms; all 504,000,000 stored | Pass |

### T13: 280,000 points per second with a server killed

The gate: 280,000 points/s (1 billion points an hour) for 30 minutes while
one KairoX server is killed a third of the way in, and every accepted point
counted back afterwards.

| | |
|---|---|
| KairoX | 3 servers (`kx1`–`kx3`), one per machine, release build, role `all` |
| Cassandra | 5.0.7, 3 nodes (one per machine, 6 GB heap, racks 1–3), replication factor 3, `LOCAL_QUORUM` |
| Machines | the same 3 virtual machines, now 8 vCPU and 16 GB RAM each; data and logs on a separate 50 GB disk |
| Load | 2 writers of 140,000 points/s each, sending to `kx1` and `kx2`; `kx3` killed (`kill -9`) at 10 min and started again after the run |

| | Writer to kx1 | Writer to kx2 |
|---|---|---|
| Points accepted | 252,000,000 | 252,000,000 |
| Refused or failed | 0 | 0 |
| Write latency p50 / p99 / max | 46.1 / 672.8 / 1,870 ms | 46.3 / 699.2 / 2,344 ms |
| Stored (counted afterwards) | 252,000,000 | 252,000,000 |

Cassandra could not keep up with 280,000 points/s with three copies of
each point on these machines: it timed out and reported itself overloaded
from about minute 30 on. KairoX went on accepting at full rate and held the
difference in its write-ahead logs (about 90,000 batches at the end), which
it stored in the 16 minutes after the load stopped. Writes never waited for
Cassandra. Counting the points needs small time windows while Cassandra is
this busy: one count over the whole run timed out.

The first run of this gate found a bug: after five timeouts in a row from a
Cassandra that still answered its health check, KairoX set a batch aside in
its dead-letter directory as if Cassandra had rejected it. 28,714 of
504,000,000 points (0.006%) went there; they were kept on disk, not lost,
but not stored either. A timeout or "overloaded" now only delays a batch
(bug 6 below); the second run above set nothing aside.

The same gate at 150,000 points/s on a single Cassandra node with a 2 GB
heap (the first setup) also stored every point, but that Cassandra ran out
of memory at 280,000 points/s.

## Phase 4: hardening

*Run on 15 December 2026 on the phase 4 code (PR 41, commit `39be1a7`),
installed fresh with the release bundle on three servers with 16 GB of
memory, mutual TLS between servers, and the suite started with
`tools/cluster-test/run.py --rf 2 phase4`.*

| Test | Result |
|---|---|
| P1 WAL copy on a peer, server killed under load | Pass: the peer replayed 1,462 points once; 2.4M sent, 2.4M stored |
| P2 Cassandra stopped under load | Pass: 18 of 18 queries answered from the WAL; 4.5M accepted, 4.5M stored |
| P3 Compressing stored data into point blocks | Pass: identical query results before and after |
| P4 Snapshot on kx1, download from kx2, restore | Pass: checksum matches; 600,000 points restored |
| P5 Audit signature column on upgrade | Pass |
| P6 Security policy set on one server | Pass: enforced on every server within 19 s |
| P7 Client-certificate login over HTTPS | Pass |
| P8 IQ and OQ on every server | Pass: IQ 6 pass, 2 skipped; OQ 14 pass, 1 skipped |
| P9 In-app alerts | Pass: raised once in the cluster |
| Gate: 280,000 points/s for 30 min, kx3 killed at minute 10 | 504,000,000 points at 279,984/s, 0 refused, 0 errors; every point stored exactly once |

Cassandra needed about 40 minutes after the load to catch up (38 minutes
with 3 copies, 40 with 2), because each KairoX server writes its backlog into
Cassandra at about 4 MB/s. Points waited safely in the write-ahead log (up
to 4.5 GB per server) and queries included them meanwhile. This is accepted
as a known limit for phase 4; faster writing into Cassandra comes later.

**Rerun on 20 December 2026** with `wal.flush_concurrency` (each server
writes up to 8 chunks of its backlog at once): 504,000,000 points at
279,969/s, 0 refused, 0 errors, kx3 killed at minute 10; the catch-up took
about 30 minutes (1,794 s) instead of 40. Cassandra was then the limit:
its CPU ran at 5.3 to 6.8 of 8 cores with client requests queued, while
local write latency stayed under 1 ms and the disks were not busy. The
point count could not be read back during the catch-up (queries timed
out under that load); the earlier runs checked it exactly.

Bugs found by these runs and fixed before the final run: queries failed
while Cassandra was down; the signature switches were per server; a snapshot
could not be restored on a fresh install; the data folder was readable by
everyone; a Cassandra timeout was reported as a partial answer; cluster
setup advertised the wrong network address.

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
5. **A full disk answered 500** to writes. When the write-ahead log cannot
   take a write (disk full, a failed write) the answer is now 503 "retry".
   Found when a runaway container log filled two test machines' system
   disks during the gate.
6. **An overloaded Cassandra sent batches to the dead-letter directory**
   (found by the gate, see above). Only a batch Cassandra rejects is set
   aside now; a new test checks that timeouts never are.

## Limits of this test

- The failure tests (F1–F4, T1–T8) ran with one Cassandra node: they are
  about KairoX. The gate ran on a 3-node Cassandra with replication factor 3;
  a Cassandra node going down is standard Cassandra behaviour, see
  [Scale to N nodes](../../install/scale/) for the layouts.
- Small virtual machines that share a host; absolute latencies on real
  hardware will differ.
