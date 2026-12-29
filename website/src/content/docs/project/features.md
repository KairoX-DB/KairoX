---
title: Feature status
description: Every planned KairoX feature with its phase and current status.
---

<span class="kx-ok">Done</span> built and tested ·
<span class="kx-wip">In progress</span> partly built ·
<span class="kx-plan">Planned</span> not started

## KairosDB compatibility

| Feature | Phase | Status |
|---|---|---|
| `POST /api/v1/datapoints` (JSON, gzip, array or single object) | 0 | <span class="kx-ok">Done</span> |
| `POST /api/v1/datapoints/query` with tag filters | 0 | <span class="kx-ok">Done</span> |
| `metricnames` (with `?prefix=`), `tagnames`, `tagvalues`, `version`, `health/check`, `health/status` | 0–1 | <span class="kx-ok">Done</span> |
| Telnet ingest | — | Removed (use REST) |
| `POST /api/v1/datapoints/query/tags` | 1 | <span class="kx-ok">Done</span> |
| Delete data points and metrics | 1 | <span class="kx-ok">Done</span> |
| Group by tag | 0 | <span class="kx-ok">Done</span> |
| 15 aggregators | 1 | <span class="kx-ok">Done</span> |
| Exact KairosDB bucketing, calendar units, `time_zone` | 1 | <span class="kx-ok">Done</span> |
| Golden tests against KairosDB 1.3.0 (43 cases) | 0 | <span class="kx-ok">Done</span> |
| Per-series and across-series aggregation (horizontal and vertical): `across_series` with `avg`, `min`, `max`, `sum`, `count`, several at once, per group, with the number of series behind each value (KairoX extension) | 1.x | <span class="kx-ok">Done</span> ([guide](../../guides/across-series/)) |
| Group by time, value, bin | 2 | <span class="kx-ok">Done</span> |
| `filter`, `gaps`, `save_as`, `score`, `sma`, `trim` (all 21 of KairosDB 1.3) | 2 | <span class="kx-ok">Done</span> |
| Rollups (API and UI) | 2 | <span class="kx-ok">Done</span> |
| Metadata and features APIs | 2 | <span class="kx-ok">Done</span> |
| Metadata API: golden tests against KairosDB ([#56](https://github.com/KairoX-DB/KairoX/issues/56)) | V2 | <span class="kx-plan">Planned</span> |
| Extension SDK: aggregators, data types, storage backends, HTTP services ([#55](https://github.com/KairoX-DB/KairoX/issues/55)) | V2 | <span class="kx-plan">Planned</span> |
| Beast mode: long queries on every core, one after the other | 1.x | <span class="kx-ok">Done</span> ([guide](../../guides/beast-mode/)) |
| Query cache, kill query | 2 | <span class="kx-ok">Done</span> |
| Import from an existing KairosDB keyspace | 2 | <span class="kx-ok">Done</span> |
| Export to JSON lines (KairosDB export format), CSV or Parquet as a background job | 2 | <span class="kx-ok">Done</span> |
| Import KairoX and KairosDB export files, write bodies, CSV and Parquet, with dry run | 2 | <span class="kx-ok">Done</span> |
| Graphite ingest | — | Dropped |

## Storage

| Feature | Phase | Status |
|---|---|---|
| Storage traits and conformance suite | 0 | <span class="kx-ok">Done</span> |
| In-memory backend persisted with the binary WAL | 0 | <span class="kx-ok">Done</span> |
| Cassandra 5.0.7+ backend with roaring-bitmap tag index | 1 | <span class="kx-ok">Done</span> |
| Binary WAL: CRC, group commit, circuit breaker, replay, backpressure | 1 | <span class="kx-ok">Done</span> |
| Compressed point blocks (Gorilla) | 4 | <span class="kx-ok">Done</span> |
| Separate `dc_write` / `dc_read` datacenters | 3 | <span class="kx-ok">Done</span> |
| Postgres backend | V2 | <span class="kx-plan">Planned</span> |

## Web UI

| Feature | Phase | Status |
|---|---|---|
| App shell (React, Vite, Tabler, light and dark) | 0 | <span class="kx-ok">Done</span> |
| Query explorer | 1 | <span class="kx-ok">Done</span> |
| Query explorer: combine series with **Across series** | 1.x | <span class="kx-ok">Done</span> |
| Setup, login, API key and password pages | 1 | <span class="kx-ok">Done</span> |
| Jobs page: export, import, backup, progress, downloads | 2 | <span class="kx-ok">Done</span> |
| Rollups pages | 2 | <span class="kx-ok">Done</span> |
| Settings page | 2 | <span class="kx-ok">Done</span> |
| Connectors page | V2 | <span class="kx-plan">Planned</span> |
| Cassandra storage page: free space per data folder, browse a node's disks and add a data folder | V2 | <span class="kx-plan">Planned</span> |
| Cluster pages (servers, shards, backlogs, Cassandra storage) | 3 | <span class="kx-ok">Done</span> |

## Security

| Feature | Phase | Status |
|---|---|---|
| Access modes: passwordless, mixed, authenticated | 1 | <span class="kx-ok">Done</span> |
| Mandatory admin password (Argon2id), setup token | 1 | <span class="kx-ok">Done</span> |
| API keys (Bearer or Basic on REST) | 1 | <span class="kx-ok">Done</span> |
| HTTPS, Cassandra TLS with optional client certificate | 1 | <span class="kx-ok">Done</span> |
| Users, groups, per-metric ACL | 2 | <span class="kx-ok">Done</span> |
| Audit log | 2 | <span class="kx-ok">Done</span> |
| Node-to-node mTLS | 3 | <span class="kx-ok">Done</span> |
| Client-certificate login | 4 | <span class="kx-ok">Done</span> |

## Cluster

| Feature | Phase | Status |
|---|---|---|
| Node roles: ingest, query, coordinator | 3 | <span class="kx-ok">Done</span> |
| Discovery: seeds, DNS, Kubernetes, mDNS | 3 | <span class="kx-ok">Done</span> |
| Gossip membership and leader election | 3 | <span class="kx-ok">Done</span> |
| 4,096 virtual shards, rendezvous hashing, gRPC forwarding | 3 | <span class="kx-ok">Done</span> |
| Separate read and write datacenters | 3 | <span class="kx-ok">Done</span> |
| Cluster and Cassandra topology pages with scaling advice | 3 | <span class="kx-ok">Done</span> |
| Multi-server and failure tests on real servers | 3 | <span class="kx-ok">Done</span> ([report](../../benchmarks/cluster-test-report/)) |
| Optional Kafka / Redpanda tier | 3 | <span class="kx-ok">Done</span> |
| WAL replication to a peer | 4 | <span class="kx-ok">Done</span> |

## Industrial historian

| Feature | Phase | Status |
|---|---|---|
| Data quality per value (OPC UA severities) | 1–2 | <span class="kx-ok">Done</span> (stored, returned on raw queries, bad values left out of aggregates) |
| Source and server timestamps | 2 | <span class="kx-ok">Done</span> |
| Corrections that keep originals | 2 | <span class="kx-ok">Done</span> |
| Annotations | 2 | <span class="kx-ok">Done</span> |
| Historian aggregates: `twa`, `interpolate`, `at_time`, `duration_in_state` | 2 | <span class="kx-ok">Done</span> ([guide](../../guides/historian/)) |
| String, boolean and state values | 2 | <span class="kx-ok">Done</span> |
| Connector gRPC interface and SDK | 2 | <span class="kx-ok">Done</span> |
| MCP server for AI assistants, read only | | <span class="kx-ok">Done</span> ([guide](../../connectors/ai-assistants/)) |
| Grafana data source (separate release) | | <span class="kx-ok">Done</span> ([guide](../../connectors/grafana/)) |
| Deadband and swinging-door compression, also of stored data | 3 | <span class="kx-ok">Done</span> ([guide](../../guides/compression/)) |
| ISA-95 asset hierarchy | 3 | <span class="kx-ok">Done</span> ([guide](../../guides/assets/)) |
| Clock drift warnings | 1 | <span class="kx-ok">Done</span> |
| Event store for alarms, operator actions and system messages ([#88](https://github.com/KairoX-DB/KairoX/issues/88)) | V2 | <span class="kx-plan">Planned</span> |
| Alarms and events over OPC UA ([#89](https://github.com/KairoX-DB/KairoX/issues/89)) | V2 | <span class="kx-plan">Planned</span> |
| Alarm life cycle and a list of active alarms ([#90](https://github.com/KairoX-DB/KairoX/issues/90)) | V2 | <span class="kx-plan">Planned</span> |
| Alarm reports ([#95](https://github.com/KairoX-DB/KairoX/issues/95)) | V2 | <span class="kx-plan">Planned</span> |
| Plant audit trail: who changed what, from what to what, and why ([#93](https://github.com/KairoX-DB/KairoX/issues/93)) | V2 | <span class="kx-plan">Planned</span> |
| Batches and event frames: ask for data by batch, shift or stoppage ([#94](https://github.com/KairoX-DB/KairoX/issues/94)) | V2 | <span class="kx-plan">Planned</span> |
| Roll-ups that recalculate after late values, a switch on each ([guide](../../guides/rollups/#values-that-arrive-late)) | V2 | <span class="kx-ok">Done</span> |
| Gaps after an outage filled from the plant server's history ([#92](https://github.com/KairoX-DB/KairoX/issues/92)) | V2 | <span class="kx-plan">Planned</span> |
| Calculated tags and manual entry ([#96](https://github.com/KairoX-DB/KairoX/issues/96)) | V2 | <span class="kx-plan">Planned</span> |
| Retention per data set, for example audit events for years and fast data for months ([#97](https://github.com/KairoX-DB/KairoX/issues/97)) | V2 | <span class="kx-plan">Planned</span> |
| The source's original quality code, kept beside good, uncertain and bad ([#86](https://github.com/KairoX-DB/KairoX/issues/86)) | V2 | <span class="kx-plan">Planned</span> |
| API changes for a SQL Server connector ([#87](https://github.com/KairoX-DB/KairoX/issues/87)) | V2 | <span class="kx-plan">Planned</span> |
| Events from vendor systems such as FactoryTalk, Experion and Exaquantum, once we can test against them ([#98](https://github.com/KairoX-DB/KairoX/issues/98)) | V2 | <span class="kx-plan">Planned</span> |

## Operations

| Feature | Phase | Status |
|---|---|---|
| Docker image (Debian slim, non-root, tini) | 0 | <span class="kx-ok">Done</span> |
| systemd unit with hardening | 0 | <span class="kx-ok">Done</span> |
| TOML config with environment overrides | 0 | <span class="kx-ok">Done</span> |
| Graceful shutdown on SIGTERM, TLS reload on SIGHUP | 0–1 | <span class="kx-ok">Done</span> |
| Prometheus metrics endpoint (`GET /metrics`) | 1 | <span class="kx-ok">Done</span> |
| Query slots so heavy queries never hold up writes; optional separate UI/admin port | 1 | <span class="kx-ok">Done</span> |
| Encrypted configuration and security backup, with preview and restore | 2 | <span class="kx-ok">Done</span> |
| Scheduled exports and backups | 2 | <span class="kx-ok">Done</span> |
| Job files in S3, Azure or GCS | 2 | <span class="kx-ok">Done</span> |
| Cassandra snapshot backup and restore from the UI | 4 | <span class="kx-ok">Done</span> |
| Helm chart | 3 | <span class="kx-ok">Done</span> |
