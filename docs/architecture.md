# KairoX architecture

The full build plan lives in the project's plan document; this page is the
code-level map. Decisions with trade-offs are recorded in [adr/](adr/).

## One binary, four roles

`kairox` runs as `ingest`, `query`, `coordinator` or `all` (small installs).

```
             load balancer (HTTP L7)          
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

Coordinators (any 3 nodes) hold the shard map and schedule rollups; leader
election uses a Cassandra lightweight-transaction lease.

## Crate map

```
kairox-server ──> kairox-api ──> kairox-query ──> kairox-storage ──> kairox-wal
      │               └────────> kairox-ingest        ▲    └──────> kairox-core
      ├──> kairox-storage-cassandra ──────────────────┘
      ├──> kairox-kairosdb ──> kairox-jobs, kairox-storage-cassandra   (reads KairosDB, for imports)
      ├──> kairox-auth
      └──> kairox-cluster
kairox-connector-sdk ──> kairox-core   (used by connectors; also holds the generated gRPC code)
kairox-api ──> kairox-connector-sdk     (the connector gRPC endpoint)
```

Rules:

- `kairox-core` has no IO and minimal dependencies.
- Only `kairox-storage-*` crates talk to a database, and `kairox-kairosdb`
  to read a KairosDB being imported. Everything else uses the traits in
  `kairox-storage`.
- Parsers (`kairox-ingest`) are pure functions so they can be fuzzed and
  benchmarked.
- Network listeners live in `kairox-api` (HTTP, and gRPC for connectors). There is
  no telnet listener (ADR 0010).

## Write path

1. A client posts JSON (or a connector sends a batch).
2. `kairox-ingest` parses it into `WriteBatch`es and validates it.
3. ACL check per distinct metric (phase 2); a denied metric rejects the whole batch.
4. The batch is appended to the local WAL (`kairox-wal`). The client gets
   204 after the group commit's fsync.
5. A flusher (`kairox_storage::buffered`) tails the WAL and writes to
   Cassandra in batches of up to 20,000 points, then checkpoints and deletes
   finished segments. Records not flushed yet stay decoded in memory (the
   tail, up to `wal.tail_max_points`) for queries.
6. If Cassandra is down, a circuit breaker backs off (up to 10 s) and the WAL
   keeps filling up to a disk budget, then the node returns 503
   (backpressure). When Cassandra returns, the WAL
   is replayed oldest first, optionally at a capped rate.

## Isolation between ingest and queries

One HTTP port (8080) serves writes, queries and, by default, the web UI.
Static UI files cost next to nothing; the queries the UI sends are ordinary
queries. Queries run under a fixed number of slots (`max_concurrent_queries`,
default 2 x CPUs). A query that finds no free slot within
`query_queue_timeout_secs` gets 503, so a burst of heavy queries cannot
starve writes, which never wait for a slot. With beast mode on
(`[performance] beast_mode`), a query past 2 million points gives its slot
back and waits for the single long-query turn, where it decodes on every core. `admin_listen` moves the UI and
the login and API key endpoints to a second port that can be firewalled
off. Dedicated ingest and query nodes (phase 3) separate them fully.

## Read path

1. Query JSON is validated (`kairox-query`).
2. The tag index resolves the series set (roaring bitmaps, phase 1).
3. Points are read from `dc_read` and merged with the answering node's
   unflushed WAL tail, so acknowledged points are visible at once, also
   while Cassandra is behind ([ADR 0018](adr/0018-wal-peer-replication.md)).
   Tails of other ingest nodes are not fetched: with forwarding on, a
   query on another node sees their points once flushed.
4. Group by, then the aggregator chain, then limit and order.

## Storage layer

Four traits in `kairox-storage`: `SeriesIndex`, `PointStore`, `MetaStore` and
`ServiceKeyStore`, where services keep state that survives a restart.
Every backend runs `kairox_storage::conformance::run_all` in its tests.
A backend shared by several nodes also stores the security, job and audit
records, through `SecretStore` and `AuditStore` in `kairox_storage::records`.
Those have their own checks in the suite: `secret_store` and `audit_store`.
See [ADR 0002](adr/0002-cassandra-first-storage-abstraction.md) and the schema
in `crates/kairox-storage-cassandra/src/lib.rs`. Finished hours are packed
into compressed Gorilla blocks by the `pack_blocks` job; reads merge blocks
with rows, rows winning ([ADR 0019](adr/0019-compressed-point-blocks.md)).

## Security

Access mode (passwordless, mixed, authenticated) plus a mandatory admin
password. See [ADR 0006](adr/0006-security-model.md).

Phase 1 as built:

- The admin password hash (Argon2id, m=19 MiB, t=2, p=1) and API key
  records (SHA-256 of the key, name, permission) are JSON values in
  `kairos_security.kv` (k text PRIMARY KEY, v text), read and written at
  LOCAL_QUORUM in the write datacenter. The memory backend keeps them in
  `<data_dir>/security.json` (mode 0600). Every node caches them and reloads
  every 30 seconds, so a key revoked on one node stops working everywhere
  within 30 seconds.
- On first start (no admin password in the store) the node logs a one-time
  setup token. `POST /api/v1/auth/setup` re-reads the store first, so a
  password set on another node is never overwritten. If the store cannot
  be read at start (Cassandra down) no token is issued until it can.
- The axum middleware maps each route to what it needs: nothing (version,
  health, auth), read, write, or admin (API keys, password). Credentials:
  `Bearer <key>`, Basic (admin password, or any user with a key as the
  password; a successful Argon2 check is cached for 5 minutes), or the
  `kairox_session` cookie (HttpOnly, SameSite=Strict, Secure on HTTPS).
- TLS uses rustls with the aws-lc-rs provider (TLS 1.2 and 1.3) for HTTPS
  and Cassandra. Users, groups, per-metric ACLs and the audit log
  follow in phase 2.

## Cluster

Discovery by seed list, DNS, Kubernetes or mDNS, with a Cassandra registry
table as fallback. Membership by gossip (`chitchat`). Series hash into 4,096
virtual shards spread over ingest nodes. See [ADR 0007](adr/0007-gossip-wal-split-clusters.md).
Each node copies its WAL to one peer (`kairox_storage::buffered` sender,
`kairox_cluster::replica` receiver), which replays the copy into storage when
the node dies; see [ADR 0018](adr/0018-wal-peer-replication.md).

## Deployment (Linux-first)

| Item | Location |
|---|---|
| Binary | `/usr/bin/kairox` |
| Config | `/etc/kairox/kairox.toml` ([default](../deploy/config/kairox.toml)) |
| Data (WAL, local state) | `/var/lib/kairox` |
| UI static files | `/usr/share/kairox/ui` |
| systemd unit | [deploy/systemd/kairox.service](../deploy/systemd/kairox.service) |
| Container | [deploy/docker/Dockerfile](../deploy/docker/Dockerfile) |

See [ADR 0008](adr/0008-linux-first.md).
