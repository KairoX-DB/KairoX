# Multi-server cluster test plan (phase 3)

Phase 3 is done only when these tests pass on real servers. The in-process
tests (`crates/kairox-cluster/tests`, `tests/api/cluster.rs`) cover the
logic; this plan covers what only real machines show: network failures,
process kills, restarts, clock skew and load.

## Setup

- **Servers:** the test server (172.16.0.11, Cassandra) plus 3 more, named
  `kx1` to `kx4` below. Same KairoX build on all.
- **Cassandra:** the existing one, keyspace `kx_cluster_test`, replication 1.
- **Config on each server:** `[cluster] enabled = true`, its own `node_id`,
  one shared `secret`, `discovery = { method = "seeds", seeds = [kx1, kx2] }`,
  `gossip_interval_ms = 1000`, `dead_after_ms = 10000`, role `all` unless a
  test says otherwise. Mutual TLS on for every test after T1.
- **Load:** `tools/loadgen` writing to all servers through a round-robin
  list, 10,000 series, fixed values so totals can be checked.
- **Checks after each test:** for every series, the count of points in
  Cassandra equals the count written (loadgen keeps a ledger); no point is
  lost or doubled. Each server's `GET /api/v1/cluster` agrees on members and
  shard owners. `kairox_cluster_rejected_calls_total` stays 0.

What is measured, per test: time until all servers agree (convergence),
points forwarded and fallback points, write errors seen by the client, p99
write latency.

## Tests

| # | Scenario | Steps | Pass when |
|---|---|---|---|
| T1 | Bootstrap | Start kx1..kx4 one by one, 10 s apart | All 4 see 4 members within 5 s of the last start; shards spread 25% ± 3% each; exactly one leader |
| T2 | Join under load | Load at 50k points/s on kx1..kx3; start kx4 | Convergence < 5 s; only about 1/4 of shards move (to kx4); no lost or doubled points; no write errors |
| T3 | Graceful leave | Load on; `systemctl stop` kx4 | Others drop kx4's shards within 2 s (leaving flag); no lost points; no fallback points |
| T4 | Crash | Load on; `kill -9` kx3 | kx3 marked down within `dead_after_ms` + 2 s; its shards spread over the rest; points for its shards during the gap kept on the receivers (fallback counter rises); none lost |
| T5 | Crash and return | After T4, start kx3 again | Rejoins with a new generation; gets back its shards; old member entry replaced, not duplicated |
| T6 | Leader handoff | Find the leader; `kill -9` it | A new leader within 15 s (lease TTL); roll-ups and schedules run once per period across the handoff (check rollup output and job list for gaps and doubles) |
| T7 | Network partition | `iptables` drop traffic on 8091 between {kx1,kx2} and {kx3,kx4} for 60 s, then heal | Each side keeps accepting writes (fallback); still exactly one leader (lease is in Cassandra); after healing, convergence < 10 s; no lost points |
| T8 | Wrong secret / no TLS | Start a 5th node with a wrong secret, then one without a certificate | Both refused; rejected-calls counter rises; cluster membership unchanged |
| T9 | Roles | kx4 as `query`, kx3 as `ingest` | kx4 owns 0 shards and forwards every write; kx3 runs no roll-ups; queries on kx4 return the same data as on kx1 |
| T10 | Cassandra outage | Stop Cassandra 2 min under load | Writes keep being accepted into each owner's WAL; leader lease lapses (no roll-ups run); after restart the WAL drains and counts match |
| T11 | Gossip at scale | Run 3 KairoX processes per server (12 nodes, different ports and node ids) | Convergence after start and after a kill < 10 s; gossip CPU and bandwidth per node logged; shard spread even |
| T12 | Restart storm | Restart all 4 servers one after another, 20 s apart, under load | No lost points; never more than one leader at a time |
| T13 | Gate | 280,000 points/s (1 billion per hour) for 30 min over 4 servers; kill one at minute 10 | Throughput stays at 280k/s with 3 servers; no lost points; p99 write latency logged |

### Failure tests

Each also sends one write and one query through every server while the
failure lasts, to record what a client of each server sees.

| # | Name | Steps | Pass when |
|---|---|---|---|
| F1 | Server cut off | Drop all traffic to and from one server's KairoX ports for 45 s under load (`iptables`, reverted automatically) | The other servers keep accepting writes and answering queries; no accepted point lost |
| F2 | KairoX killed | `kill -9` one KairoX under load | Same as F1; the killed server is marked down |
| F3 | Cassandra down | Stop Cassandra 60 s under load | Writes accepted into the write-ahead logs; queries answer 503; everything stored once it is back |
| F4 | Everything down | `kill -9` every KairoX and stop Cassandra, then start them | Back up; every accepted point stored (write-ahead log replay) |

`KX_GATE_SECS` and `KX_GATE_RATE` shorten and lower T13 on small machines.
Results: [website test report](../../website/src/content/docs/project/test-report.md).

## How it runs

A script (`tools/cluster-test/`, Python, test-only) drives each test over
SSH: deploy the build, write configs, start and stop services, run loadgen,
collect `/api/v1/cluster` and `/metrics` from every server, and check the
ledger against Cassandra. Results go to a report with one row per test and
the measurements above.

Phase 4 (P2, P4, P6, P8 and the T13 gate) runs against servers installed
with the bundle, in one command; see
[tools/cluster-test/README.md](../../tools/cluster-test/README.md).

## Needed from you

- SSH access to the extra servers (same key as the test server), and their
  addresses.
- Port 8091 open between all servers; port 8080 reachable from the test
  server.
- Permission to use `iptables` (sudo) on them for T7.
