# KairoX development plan

KairoX rebuilds KairosDB in Rust as an industrial-grade, Linux-first
time-series historian. This page is the working plan in the repo; the full
design rationale is in the project's build-plan document, and decisions are
recorded in [adr/](adr/).

- Feature status: [features.md](features.md)
- Architecture: [architecture.md](architecture.md)
- Phase gates and timing: [roadmap.md](roadmap.md)
- Releases: [releasing.md](releasing.md)

## Goals

1. **Drop-in for KairosDB 1.3**: same REST API and query JSON, proven by
   golden tests against a real KairosDB.
2. **Industrial historian**: data quality, source and server timestamps,
   corrections that keep originals, historian aggregates, asset hierarchy,
   connectors for plant protocols.
3. **Scale**: sized for 1 billion points per hour (about 280,000/s) with 10x
   headroom by adding nodes; separate ingest and query paths.
4. **Secure by default**: admin password always required, API keys, ACLs,
   TLS everywhere, audit log; IEC 62443 and 21 CFR Part 11 controls.
5. **Linux-first operations**: Docker, systemd, Kubernetes, UI for cluster
   and settings.

## Key decisions

| Decision | ADR |
|---|---|
| Cassandra 5.0.7+ first, behind storage traits; Postgres later | [0002](adr/0002-cassandra-first-storage-abstraction.md) |
| No Graphite ingest | [0003](adr/0003-drop-graphite.md) |
| OPC UA, MQTT, etc. as separate gRPC connectors | [0004](adr/0004-connectors-over-grpc.md) |
| UI: npm, React, Vite, Tabler | [0005](adr/0005-frontend-react-vite-tabler.md) |
| Access modes, local accounts, API keys, per-metric ACL in `kairos_security` | [0006](adr/0006-security-model.md) |
| Gossip discovery, local WAL, split read/write clusters | [0007](adr/0007-gossip-wal-split-clusters.md) |
| Linux-first | [0008](adr/0008-linux-first.md) |

## Work by phase

Each item below is a GitHub issue in the matching milestone (created from
`.github/planning/backlog.json`). Tick boxes here only for a quick overview;
the issues are the source of truth for status.

### Phase 0: Foundations

Workspace with storage traits, golden-test harness against KairosDB 1.3, benchmarks, Linux CI. Gate: golden harness green on the prototype's features.

- [x] Cargo workspace, storage traits, UI shell, docs, Linux packaging, CI
- [x] Golden-test harness against KairosDB 1.3 in Docker
- [x] Ingest and query benchmarks with baseline numbers ([benchmarks.md](benchmarks.md))
- [x] Add LICENSE file (Apache-2.0)
- [x] Serve the built UI from the Rust server

### Phase 1: Compatible core

REST ingest, binary WAL, Cassandra backend, tag index, 15 aggregators, query explorer UI, TLS, admin password and API keys. Gate: an existing KairosDB client and dashboard work unchanged.

- [x] Binary WAL: segments, CRC, group commit, replay
- [x] Cassandra 5.0.7+ backend (one row per point; Gorilla blocks to follow)
- [x] Tag index with roaring bitmaps
- [x] Exact KairosDB bucketing rules, calendar months/years, time_zone
- [x] Phase-1 aggregators (15 total)
- [x] POST /api/v1/datapoints/query/tags
- [x] Delete datapoints and metrics
- [x] Query explorer UI: tag filters, group_by, aggregator chain, uPlot charts
- [x] OpenAPI spec (utoipa) and generated TypeScript types
- [x] HTTPS and TLS to Cassandra
- [x] Mandatory admin password with first-start setup token
- [x] API keys (Bearer or Basic on REST)
- [x] Access modes: passwordless, mixed, authenticated
- [x] Prometheus metrics endpoint
- [x] Query slots and optional separate UI/admin listener
- [x] Data quality code stored with every value
- [x] Clock drift warning

### Phase 2: Full parity

All 21 aggregators, all groupers, rollups, metadata/admin APIs, import, users/groups/ACL/audit, settings UI, connector interface, historian features. Gate: all KairosDB 1.3 golden tests pass.

- [x] Remaining 6 aggregators (all 21 that KairosDB 1.3 has; the plan's "23" was a miscount)
- [x] Group by time, value and bin
- [x] Rollups: API, scheduler and UI page (ADR 0013)
- [x] Metadata and features APIs (KairosDB 1.3 has no other admin API; KairoX's own admin APIs are keys, jobs, schedules and restore)
- [x] Query cache and kill query
- [x] Import from an existing KairosDB keyspace
- [x] Background jobs: export (JSON lines, CSV, Parquet), import with dry run, encrypted configuration backup and restore, Jobs page (ADR 0011)
- [x] Scheduled exports and backups (ADR 0012)
- [x] Job files in object storage, encrypted exports
- [x] Users, groups and per-metric ACL ([ADR 0014](adr/0014-users-groups-acl-audit.md))
- [x] Audit log
- [x] Every setting editable in the UI
- [x] Benchmark: auth on vs off
- [x] Connector gRPC interface and kairox-connector-sdk
- [x] Source and server timestamps
- [x] Corrections that keep originals
- [x] Annotations
- [x] Historian aggregates: twa, interpolate, at_time, duration_in_state
- [x] String, boolean and state values

### Phase 3: Scale-out

Node roles, 4,096-shard routing, gossip and discovery, dc_write/dc_read split, cluster UI, Kafka tier, mTLS, 1B points/hour load test, ISA-95, compression. Gate: 280k points/s with one node down.

- [x] Node roles: ingest, query, coordinator
- [x] 4,096-shard routing with rendezvous hashing and gRPC forwarding
- [x] Gossip membership and auto-discovery (seeds, DNS, Kubernetes, mDNS)
- [x] dc_write / dc_read split
- [x] Cluster management UI
- [x] Add a server from the web UI with a one-time join key; Sync page with clock check
- [x] New server's own Cassandra joins the storage cluster; choosing the number of copies (Docker install)
- [ ] The same storage control on Kubernetes and plain Linux installs
- [x] Remove a server and change its role from the web UI
- [x] Set up a cluster guide with screenshots
- [x] Optional Kafka / Redpanda tier
- [x] Node-to-node mTLS
- [ ] Load test at 1 billion points per hour (tool and single-node run in docs/benchmarks.md; the 280k gate needs the multi-server run)
- [x] ISA-95 asset hierarchy
- [x] Deadband and swinging-door compression
- [x] Helm chart

### Phase 4: Hardening

WAL peer replication, ACL tag conditions, client certs, query limits, Postgres backend, e-signatures, IEC 62443 SL2 readiness.

- [ ] WAL replication to a peer node
- [ ] Tag conditions in ACL rules
- [ ] Client-certificate login
- [x] Automatic self-signed HTTPS certificate (one switch, renewed by KairoX, fingerprint in the UI)
- [ ] Per-user query limits
- [ ] Postgres backend
- [ ] Electronic signatures and validation package
- [ ] IEC 62443 SL2 readiness review

### Connectors

Separately released connectors over the gRPC plugin interface.

- [ ] OPC UA client connector
- [ ] MQTT and Sparkplug B connector
- [ ] OTLP metrics connector
- [ ] Edge store-and-forward agent
- [ ] OPC UA Historical Access server
- [ ] Modbus TCP connector

## Open questions

Each answer changes sizing or scope. Working guesses in brackets.

- How many active series (unique metric + tag combinations)? (Up to 10 million.)
- Raw retention, and do rollups replace raw after that? (30 days raw, 2 years of 1-minute rollups.)
- Must KairoX read an existing KairosDB keyspace, or is one-time import enough? (Import is enough.)
- Apache Cassandra or ScyllaDB? (Apache Cassandra.)
- Where will production run: Kubernetes, VMs or bare metal? (Kubernetes; Linux in any case.)
- Acknowledge writes after WAL fsync or after memory? (After fsync by default.)
- `percentile`: match KairosDB's sampling above 1,028 points, or exact / t-digest? (Exact up to 100,000, t-digest above.)
- Team size and target date for phase 1. (3 Rust and 1 frontend engineer.)
- Test and deploy server: being prepared; CI/CD to it to be added when ready.
