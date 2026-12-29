# KairoX feature list

Phase numbers follow [roadmap.md](roadmap.md). Status: ✅ done (prototype
level), 🚧 in progress, ⏳ planned.

## KairosDB compatibility

| Feature | Phase | Status |
|---|---|---|
| `POST /api/v1/datapoints` (JSON, gzip, array or single object) | 0 | ✅ |
| `POST /api/v1/datapoints/query` with tag filters | 0 | ✅ |
| `GET /api/v1/metricnames` (with `?prefix=`), `tagnames`, `tagvalues`, `version`, `health/check`, `health/status` | 0–1 | ✅ |
| Telnet protocol | — | ❌ dropped (ADR 0010); REST is the only core ingest path |
| `POST /api/v1/datapoints/query/tags` | 1 | ✅ |
| Delete datapoints (`POST /api/v1/datapoints/delete`) and metrics (`DELETE /api/v1/metric/{name}`) | 1 | ✅ |
| Group by tag | 0 | ✅ |
| Group by time, value, bin | 2 | ✅ |
| Per-series and across-series aggregation (horizontal and vertical): `across_series` with `avg min max sum count`, several at once, per group, with the number of series behind each value; KairoX extension, off unless asked for ([guide](https://kairox-db.github.io/KairoX/guides/across-series/)) | 1.x | ✅ |
| Aggregators `sum avg min max count` | 0 | ✅ (bucketing to verify) |
| Remaining 10 phase-1 aggregators: `dev diff div first last least_squares percentile rate sampler scale` | 1 | ✅ (to verify with golden tests) |
| Remaining 6 aggregators `filter gaps save_as score sma trim` (all 21 of KairosDB 1.3) | 2 | ✅ |
| Exact KairosDB bucketing rules, calendar months and years, `time_zone` | 1 | 🚧 (calendar units and `time_zone` done; golden verification pending) |
| Rollups (API and UI) | 2 | ✅ |
| Metadata and features APIs | 2 | ✅ |
| Metadata API: golden tests against KairosDB ([#56](https://github.com/KairoX-DB/KairoX/issues/56)) | V2 | ⏳ |
| Extension SDK: aggregators, data types, storage backends, HTTP services ([#55](https://github.com/KairoX-DB/KairoX/issues/55)) | V2 | ⏳ |
| Beast mode: long queries on every core, one after the other | 1.x | ✅ |
| Query cache (`cache_time`), kill query | 2 | ✅ |
| Golden tests against a real KairosDB 1.3 (192 cases, also on Cassandra with split reads on and off) | 0 | ✅ |
| Import from an existing KairosDB keyspace (job `import_kairosdb`, Jobs page) | 2 | ✅ |
| Export to JSON lines (KairosDB export format), CSV or Parquet as a background job | 2 | ✅ |
| Import KairoX and KairosDB export files, write bodies, CSV and Parquet, with dry run | 2 | ✅ |
| Encrypted exports (passphrase, AES-256-GCM in 64 KiB chunks, Argon2id key); imports detect and decrypt them | 2 | ✅ |
| Graphite ingest | — | Dropped ([ADR 0003](adr/0003-drop-graphite.md)) |

## Storage

| Feature | Phase | Status |
|---|---|---|
| Storage traits (`SeriesIndex`, `PointStore`, `MetaStore`, `ServiceKeyStore`) and conformance suite | 0 | ✅ |
| In-memory backend persisted with the binary WAL (dev/demo) | 0 | ✅ |
| Cassandra 5.0.7+ backend with tag index (roaring bitmaps), passes conformance | 1 | ✅ |
| Compressed point blocks (Gorilla) | 4 | ✅ |
| Binary WAL: CRC, group commit, circuit breaker, replay, backpressure | 1 | ✅ |
| Separate `dc_write` / `dc_read` datacenters | 3 | ✅ |
| Postgres backend | V2 | ⏳ |

## Web UI

| Feature | Phase | Status |
|---|---|---|
| App shell (React, Vite, Tabler, light/dark) | 0 | 🚧 |
| Query explorer replacing KairosDB `index.html` | 1 | ✅ (tag filters, group by, aggregator chain, uPlot charts, shareable URL) |
| Query explorer: combine series with **Across series** (average, minimum, maximum, sum, count) | 1.x | ✅ |
| Rollups pages | 2 | ✅ |
| Security section: users, groups, metric access, API keys, audit log, your password | 2 | ✅ |
| Jobs page: export, import, backup, progress, downloads | 2 | ✅ |
| Settings page: every server setting, generated from the schema (search, help, defaults, reset, validation, restart banner, test connection) | 2 | ✅ |
| Connectors page | V2 | ⏳ |
| Cassandra storage page: free space per data folder, browse a node's disks and add a data folder | V2 | ⏳ |
| Cluster pages: overview, servers, shard map | 3 | ✅ |

## Security

| Feature | Phase | Status |
|---|---|---|
| Access modes: passwordless, mixed, authenticated | 1 | ✅ |
| Mandatory admin password (Argon2id), setup token on first start | 1 | ✅ |
| API keys (Bearer or Basic on REST) | 1 | ✅ |
| HTTPS (reload on SIGHUP), Cassandra TLS with optional client certificate | 1 | ✅ |
| Users, groups, per-metric ACL (exact, prefix, glob), with a test-access check | 2 | ✅ |
| API keys limited to metric patterns | 2 | ✅ |
| Audit log (Cassandra or file, filters and CSV download in the UI) | 2 | ✅ |
| Node-to-node mTLS (cluster port, with a shared cluster secret) | 3 | ✅ |
| Client-certificate login | 4 | ✅ |
| ACL rules with tag conditions (series-level access on every data path) | 4 | ✅ |
| Per-user, per-group and per-API-key limits: queries at once, points per query, query time, ingest rate | 4 | ✅ |
| Electronic signatures (21 CFR Part 11 / Annex 11), password length and session timeouts | 4 | ✅ |
| Security policy settings (signatures, passwords, sessions, lockout, notice, key life, audit-safe changes) cluster-wide in the shared security store | 4 | ✅ |
| Sign-in notice (system use notification), optionally with "I agree" | 4 | ✅ |
| API key expiry, with a longest key life and a 14-day warning | 4 | ✅ |
| Account lockout after failed sign-ins or signatures, cluster-wide; unlock on the Users page or with `kairox unlock` | 4 | ✅ |
| Content-Security-Policy and other browser headers; Origin check on the UI's changes (CSRF) | 4 | ✅ |
| Audit-safe changes: refuse changes the audit log cannot record (`security.audit_required`) | 4 | ✅ |
| In-app alerts on the Monitor page | 4 | ✅ |

## Cluster

| Feature | Phase | Status |
|---|---|---|
| Node roles: ingest, query, coordinator, all | 3 | ✅ |
| Discovery: seeds, DNS, Kubernetes (headless Service), mDNS | 3 | ✅ |
| Gossip membership over the authenticated gRPC cluster port (ADR 0016) | 3 | ✅ |
| 4,096 virtual shards, rendezvous hashing, gRPC forwarding, local fallback | 3 | ✅ |
| Leader election (Cassandra lease) for roll-ups and schedules | 3 | ✅ |
| Separate read datacenter with its own consistency | 3 | ✅ |
| Cassandra topology and scaling advice: snitch, datacenters, racks, replication, disk use per server (`/api/v1/cluster/storage`, Cluster > Storage) | 3 | ✅ |
| Multi-server and failure tests on real servers ([report](https://kairox-db.github.io/KairoX/project/test-report/)) | 3 | ✅ |
| Query nodes reading unflushed WAL tails | 4 | ✅ |
| Optional Kafka / Redpanda tier (`[kafka]`: produce, consume or both; pure-Rust client; ack after the brokers, offsets committed after the store write; `kairox_kafka_*` metrics; [ADR 0015](adr/0015-kafka-tier.md)) | 3 | ✅ (broker TLS and SASL since phase 4; static partition assignment) |
| WAL replication to a peer | 4 | ✅ |

## Industrial historian

| Feature | Phase | Status |
|---|---|---|
| Data quality per value (OPC UA severities): stored, `include_quality` on raw queries, bad values left out of aggregates, time-weighted aggregates and chart lines stop at them, shown in the explorer table | 1–2 | ✅ (aggregate quality output in phase 2) |
| Source and server timestamps | 2 | ✅ |
| Corrections that keep originals (`/api/v1/datapoints/corrections`) | 2 | ✅ |
| Annotations (`/api/v1/annotations`, Explorer chart) | 2 | ✅ |
| Historian aggregates: `twa`, `interpolate`, `at_time`, `duration_in_state` | 2 | ✅ |
| String, boolean and state values | 2 | ✅ |
| Connector gRPC interface (`kairox.connector.v1`: handshake, health, streaming write with acks and backpressure) and `kairox-connector-sdk` client with retries and reconnect ([docs/connectors.md](connectors.md)) | 2 | ✅ (store-and-forward on disk and the Connectors page to come) |
| MCP server for AI assistants (`POST /mcp`, read only, `http.mcp`) and a skill ([ADR 0023](adr/0023-embedded-mcp-server.md)) | – | ✅ |
| Deadband and swinging-door compression per metric or prefix, at ingest, with stats and a preview on stored data (`/api/v1/compression`, Assets > Compression) | 3 | ✅ |
| ISA-95 asset hierarchy with metric bindings and live values (`/api/v1/assets`, Assets > Asset tree) | 3 | ✅ |
| Compressing stored data with a deadband or swinging-door rule (job `compress`, Assets > Compression), with a dry run | 3 | ✅ |
| Clock drift warnings (`max_clock_drift_secs`, `kairox_future_points_total`) | 1 | ✅ |
| Event store for alarms, operator actions and system messages ([#88](https://github.com/KairoX-DB/KairoX/issues/88)) | V2 | ⏳ |
| Alarms and events over OPC UA ([#89](https://github.com/KairoX-DB/KairoX/issues/89)) | V2 | ⏳ |
| Alarm life cycle and a list of active alarms ([#90](https://github.com/KairoX-DB/KairoX/issues/90)) | V2 | ⏳ |
| Alarm reports ([#95](https://github.com/KairoX-DB/KairoX/issues/95)) | V2 | ⏳ |
| Plant audit trail: who changed what, from what to what, and why ([#93](https://github.com/KairoX-DB/KairoX/issues/93)) | V2 | ⏳ |
| Batches and event frames: ask for data by batch, shift or stoppage ([#94](https://github.com/KairoX-DB/KairoX/issues/94)) | V2 | ⏳ |
| Roll-ups that recalculate after late values, a switch on each ([#91](https://github.com/KairoX-DB/KairoX/issues/91)) | V2 | ✅ |
| Gaps after an outage filled from the plant server's history ([#92](https://github.com/KairoX-DB/KairoX/issues/92)) | V2 | ⏳ |
| Calculated tags and manual entry ([#96](https://github.com/KairoX-DB/KairoX/issues/96)) | V2 | ⏳ |
| Retention per data set, for example audit events for years and fast data for months ([#97](https://github.com/KairoX-DB/KairoX/issues/97)) | V2 | ⏳ |
| The source's original quality code, kept beside good, uncertain and bad ([#86](https://github.com/KairoX-DB/KairoX/issues/86)) | V2 | ⏳ |
| API changes for a SQL Server connector ([#87](https://github.com/KairoX-DB/KairoX/issues/87)) | V2 | ⏳ |
| Events from vendor systems such as FactoryTalk, Experion and Exaquantum, once we can test against them ([#98](https://github.com/KairoX-DB/KairoX/issues/98)) | V2 | ⏳ |

## Connectors (separate releases)

Available: [Grafana data source](https://github.com/KairoX-DB/kairox-grafana-connector)
(unsigned until it is in the Grafana catalog).

In testing: [OPC UA client](https://github.com/KairoX-DB/OPCUA-Connector). Connectors find KairoX on the
network and ask for a key that an administrator accepts (ADR 0024).

Planned: MQTT / Sparkplug B, OTLP, edge store-and-forward agent, OPC UA
Historical Access server, Modbus TCP.

## Operations (Linux)

| Feature | Phase | Status |
|---|---|---|
| Docker image (Debian slim, non-root, tini) | 0 | ✅ |
| systemd unit with hardening | 0 | ✅ |
| TOML config at `/etc/kairox/kairox.toml`, env overrides | 0 | ✅ |
| Graceful shutdown on SIGTERM | 0 | ✅ |
| Prometheus metrics endpoint (`GET /metrics`) | 1 | ✅ |
| Query slots so heavy queries never hold up writes; optional separate UI/admin port | 1 | ✅ |
| Encrypted configuration and security backup, with preview and restore | 2 | ✅ |
| Scheduled exports and backups | 2 | ✅ |
| Job files in S3 (and MinIO, Ceph, R2), Azure Blob, GCS or a mounted directory (`[jobs] storage`), with a connection test | 2 | ✅ |
| Cassandra snapshot backup and restore from the UI; in a cluster, any server downloads or restores a file held on another server's disk (cluster gRPC `ReadJobFile`) | 4 | ✅ |
| Helm chart (`deploy/helm/kairox`): `all` StatefulSet or ingest StatefulSet + query Deployment + coordinator StatefulSet, headless cluster Service, PDBs, probes, non-root read-only pods | 3 | ✅ (cluster keys forward-looking) |
| Load generator (`tools/loadgen`) with exact stored-count check, 1 billion points/hour test ([benchmarks](benchmarks.md#load-test-1-billion-points-per-hour)) | 3 | ✅ (280k points/s for 30 min on 3 servers with one killed, all 504M points stored) |
