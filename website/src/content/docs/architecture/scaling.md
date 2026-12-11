---
title: Scaling and clusters
description: How KairoX scales from one node to a cluster handling a billion points per hour.
---

KairoX is sized for **1 billion points per hour** (about 280,000 points per
second) with 10x headroom by adding nodes. Clustering is phase 3 of the
[roadmap](../../project/roadmap/); this page describes the design so you can
plan for it. Today, run one or more independent `all` nodes against a shared
Cassandra cluster behind a load balancer.

## Topologies

| Size | Layout |
|---|---|
| Small | 1 to 3 `all` nodes, one Cassandra datacenter |
| Medium | 3+ `all` nodes, Cassandra with `dc_write` and `dc_read` |
| Large | Separate ingest and query node pools, three coordinators, two datacenters, optional Kafka tier |

## Node roles

| Role | Does |
|---|---|
| `ingest` | Accepts REST and connector writes; owns shards; runs the WAL |
| `query` | Plans queries, fans out to Cassandra, merges unflushed tails from ingest nodes, aggregates |
| `coordinator` | Holds the shard map, schedules rollups; leader elected by a Cassandra LWT lease |
| `all` | Everything, for small installs |

## Discovery and membership

Nodes find each other by seed list, DNS, Kubernetes or mDNS, with a
Cassandra registry table as a fallback. Membership and failure detection use
gossip (the `chitchat` library).

## Sharding

Series hash into **4,096 virtual shards**, spread over ingest nodes by
rendezvous hashing. A node that receives a point for a shard it does not own
forwards it over gRPC. When a node joins or leaves, only its shards move.

## Separate read and write datacenters

```
ingest nodes ──LOCAL_QUORUM──> dc_write ══replication══> dc_read <──LOCAL_ONE/QUORUM── query nodes
```

Ingest writes to `dc_write`; queries read from `dc_read`. Heavy dashboards
never slow ingest, and each datacenter can be sized for its job. Query nodes
read unflushed tails from ingest nodes to hide replication lag.

## Beyond 10 million points per second

An optional **Kafka or Redpanda tier** sits between ingest and storage for
very high rates and for surviving the loss of an ingest node's disk. It is
available now (off by default); see [Kafka tier](../kafka/).

## Phase 3 gate

The cluster must sustain **280,000 points per second with one node down**,
proven by a load test at 1 billion points per hour. The load generator
(`tools/loadgen`) and the single-node results so far are in
[the benchmarks](https://github.com/bisudw/KairoX/blob/main/docs/benchmarks.md#load-test-1-billion-points-per-hour).

## What the cluster UI will show

More moving parts need to be visible: node list and roles, shard ownership,
WAL buffer depth, the oldest unflushed point, and replay rate per node.

## Other scale features

- Deadband and swinging-door compression for process data (phase 3)
- ISA-95 asset hierarchy (phase 3)
- WAL replication to a peer node (phase 4)
- Helm chart for Kubernetes: see [Kubernetes (Helm)](../../install/kubernetes/)
