---
title: KairoX architecture
description: How a KairoX node is built, and how data flows on writes and queries.
---

## One binary, four roles

The `kairox` binary runs as `ingest`, `query`, `coordinator` or `all`. Small
installs run one or a few `all` nodes; large installs split the roles so
ingest and dashboards scale independently.

```
                  load balancer (HTTP)
                 |                      |
        +--------+-------+     +--------+-------+
        | ingest nodes   |     | query nodes    |---- UI, query API
        | REST,          |     | plan, fan out, |
        | connectors     |<----| aggregate      |  (unflushed tails)
        | WAL + tails    |     +--------+-------+
        +--------+-------+              |
                 | LOCAL_QUORUM         | LOCAL_ONE / LOCAL_QUORUM
        +--------v-------+     +--------v-------+
        | Cassandra      |====>| Cassandra      |
        | dc_write       | rep | dc_read        |
        +----------------+     +----------------+
```

Coordinators (any three nodes) hold the shard map and schedule rollups;
leader election uses a Cassandra lightweight-transaction lease.

## Write path

1. A client posts JSON, or a connector sends a batch.
2. The ingest parser turns it into write batches and validates them.
3. ACL check per distinct metric (phase 2). A denied metric rejects the
   whole batch.
4. The batch is appended to the local [write-ahead log](../../architecture/wal/).
   The client gets `204` after the group commit's fsync.
5. A flusher tails the WAL and writes to Cassandra in batches of up to
   20,000 points, then checkpoints and deletes finished segments.
6. If Cassandra is down, a circuit breaker backs off and the WAL keeps
   filling up to its disk budget; after that the node answers `503`. When
   Cassandra returns, the WAL is replayed oldest first.

## Read path

1. The query JSON is validated.
2. The tag index resolves the set of series (roaring bitmaps).
3. Points are read from the read datacenter.
4. Group by, then the aggregator chain, then `limit` and `order`. With
   [`across_series`](../../guides/across-series/) the chain runs on each series, and
   the series of a group are then combined per time bucket.

Points still in the answering node's WAL are merged into its results
(ADR 0018). Packed history is read from compressed blocks merged with rows
(ADR 0019).

## Crates

```
kairox-server ──> kairox-api ──> kairox-query ──> kairox-storage ──> kairox-wal
      │               └────────> kairox-ingest        ▲    └──────> kairox-core
      ├──> kairox-storage-cassandra ──────────────────┘
      ├──> kairox-auth
      └──> kairox-cluster
kairox-connector-sdk ──> kairox-core   (used by connectors, outside this repo)
```

- `kairox-core` has no IO and minimal dependencies.
- Only `kairox-storage-*` crates talk to a database; everything else uses
  the storage traits.
- Parsers are pure functions, so they can be fuzzed and benchmarked.
- Network listeners live in `kairox-api`.

## Web UI

A single-page app (React, TypeScript, Vite, Tabler) served as static files by
the server. It uses only the public REST API, so anything the UI does can be
scripted.
