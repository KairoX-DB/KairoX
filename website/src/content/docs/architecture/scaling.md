---
title: Scaling and clusters
description: How KairoX scales from one node to a cluster handling a billion points per hour.
---

KairoX is sized for **1 billion points per hour** (about 280,000 points per
second) with 10x headroom by adding nodes. This page describes the design. [Set up a cluster](../../install/cluster-setup/)
walks through building one from the web UI, step by step with screenshots,
and [Run a cluster](../../install/cluster/) covers the config-file setup.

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

Nodes find each other by seed list, DNS, a Kubernetes headless Service or
mDNS. Membership and failure detection use gossip over the node-to-node gRPC
port, authenticated by a shared secret and optionally mutual TLS
([ADR 0016](../decisions/)).

## Sharding

Series hash into **4,096 virtual shards**, spread over ingest nodes by
rendezvous hashing. A node that receives a point for a shard it does not own
forwards it over gRPC. When a node joins or leaves, only its shards move.

## Separate read and write datacenters

```
ingest nodes ──LOCAL_QUORUM──> dc_write ══replication══> dc_read <──LOCAL_ONE/QUORUM── query nodes
```

Ingest writes to `dc_write`; queries read from `dc_read`. Heavy dashboards
never slow ingest, and each datacenter can be sized for its job.
`read_consistency` picks LOCAL_QUORUM (default) or LOCAL_ONE for queries.
Query nodes also read points that ingest nodes still hold in their WAL,
so new points show up before they reach Cassandra.

## Beyond 10 million points per second

An optional **Kafka or Redpanda tier** sits between ingest and storage for
very high rates and for surviving the loss of an ingest node's disk. It is
available now (off by default); see [Kafka tier](../kafka/).

## Tested at 1 billion points per hour

The cluster sustained **280,000 points per second for 30 minutes with one
of three servers killed**, and stored every accepted point. The
[cluster test report](../../benchmarks/cluster-test-report/) has this run
and every join, failover and outage test. The cluster pages in the web UI
show the servers and their roles, shards, storage and
sync state.

## Other scale features

- Deadband and swinging-door compression for process data
- ISA-95 asset hierarchy
- WAL replication to a peer node, so a dead disk loses no points
- Helm chart for Kubernetes: see [Kubernetes (Helm)](../../install/kubernetes/)
