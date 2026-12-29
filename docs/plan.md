# KairoX development plan

KairoX Historian is a new-generation, industrial-grade, Linux-first
time-series historian in Rust. This page is the working plan in the repo; the full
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
| Cassandra 5.0.7+ first, behind storage traits; Postgres in V2 | [0002](adr/0002-cassandra-first-storage-abstraction.md) |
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
- [x] Load test at 1 billion points per hour (280,000 points/s for 30 min on 3 servers with one killed; [benchmarks.md](benchmarks.md))
- [x] ISA-95 asset hierarchy
- [x] Deadband and swinging-door compression
- [x] Helm chart

### Phase 4: Hardening

Durability without Kafka, finer access control, compliance evidence, and the
items earlier phases left open. Gate: security review and compliance
checklist pass, and the 280k points/s gate is repeated on 16 GB servers.

Multi-server tests (December 2026): P1, P3, P4, P5, P7, P9 passed; fixes
for P2 and P6 made (re-test pending), with field fixes for partial query
answers while Cassandra is down, cluster-wide security policy, snapshot
upload, data folder mode 0750 and naming the server that holds job files.

Built in three independent tracks:

**Track A: Durability**

- [x] WAL replication to a peer node
- [x] Query nodes reading unflushed WAL tails
- [x] Compressed point blocks (Gorilla), with migration of existing data (left over from phase 1)
- [x] Cassandra snapshot backup and restore from the UI (left over from phase 3)

**Track B: Security**

- [x] Tag conditions in ACL rules
- [x] Client-certificate login
- [x] Per-user and per-API-key query and ingest limits
- [x] TLS and SASL for the Kafka tier
- [x] Automatic self-signed HTTPS certificate (one switch, renewed by KairoX, fingerprint in the UI; from main)

**Track C: Compliance**

- [x] Electronic signatures (21 CFR Part 11 / EU GMP Annex 11)
- [x] Validation package: test evidence and requirement traceability
- [x] IEC 62443 SL2 readiness review: threat model, fuzzing, CodeQL findings fixed (CodeQL review still open)
- [x] IEC 62443 gaps G1-G4, G7: sign-in notice, API key expiry, account lockout, browser headers and Origin check, audit-safe changes (ADR 0022)
- [x] In-app alerts on the Monitor page (no email or webhook)
- [x] KairosDB bucketing verified by golden tests (left over from phase 1)

### V2 (after 1.0)

**Plant historian**, added on 2026-12-29. Planned order: original quality codes and the API changes, then events and alarms, then roll-ups and gaps, then the audit trail and batches, then the rest.

- [ ] Event store for alarms, operator actions and system messages ([#88](https://github.com/KairoX-DB/KairoX/issues/88))
- [ ] Alarms and events over OPC UA ([#89](https://github.com/KairoX-DB/KairoX/issues/89))
- [ ] Alarm life cycle and a list of active alarms ([#90](https://github.com/KairoX-DB/KairoX/issues/90))
- [ ] Alarm reports ([#95](https://github.com/KairoX-DB/KairoX/issues/95))
- [ ] Plant audit trail: who changed what, from what to what, and why ([#93](https://github.com/KairoX-DB/KairoX/issues/93))
- [ ] Batches and event frames: ask for data by batch, shift or stoppage ([#94](https://github.com/KairoX-DB/KairoX/issues/94))
- [x] Roll-ups that recalculate after late values, a switch on each ([#91](https://github.com/KairoX-DB/KairoX/issues/91))
- [ ] Gaps after an outage filled from the plant server's history ([#92](https://github.com/KairoX-DB/KairoX/issues/92))
- [ ] Calculated tags and manual entry ([#96](https://github.com/KairoX-DB/KairoX/issues/96))
- [ ] Retention per data set, for example audit events for years and fast data for months ([#97](https://github.com/KairoX-DB/KairoX/issues/97))
- [ ] The source's original quality code, kept beside good, uncertain and bad ([#86](https://github.com/KairoX-DB/KairoX/issues/86))
- [ ] API changes for a SQL Server connector ([#87](https://github.com/KairoX-DB/KairoX/issues/87))
- [ ] Events from vendor systems such as FactoryTalk, Experion and Exaquantum, once we can test against them ([#98](https://github.com/KairoX-DB/KairoX/issues/98))

**Platform.** Moved out of phase 4 on 2026-12-13, except the Cassandra storage page,
added on 2026-12-22, and the extension SDK and keystore items, added on
2026-12-23.

- [ ] Extension SDK ([#55](https://github.com/KairoX-DB/KairoX/issues/55)): add aggregators, data types, storage
  backends and HTTP services without forking KairoX. Which of these come
  first, and how extensions are loaded, is still to be decided
- [ ] KairosDB keystore compatibility ([#56](https://github.com/KairoX-DB/KairoX/issues/56)): the metadata API and
  the `ServiceKeyStore` trait are there; still to do are golden tests. A missing
  key is a `404`, as in KairosDB 1.3.0's source (its own unit test expects an
  empty `200`, but only from a fake store)
- [ ] Postgres backend
- [ ] Webhook alerts, as an alert connector (alert emails are dropped)
- [ ] Full Cassandra `nodetool` coverage in the UI
- [ ] Connectors page in the UI
- [ ] Cassandra storage page in the UI: see the free space of every Cassandra
  data folder on each node, browse a node's disks and add a folder on
  another disk as an extra data folder. Admins only. KairoX makes the change
  through the bundle's helper container and restarts Cassandra one node at
  a time. The disk must already be mounted in the operating system, and
  existing data is not moved onto it: new data spreads over all folders, and
  old data follows gradually as Cassandra compacts

### Connectors

Separately released connectors over the gRPC plugin interface. Not in phase
4; how connectors are packaged (possibly as plugins in their own Docker
containers) is still to be decided.

- [ ] OPC UA client connector: built in
  [its own repository](https://github.com/KairoX-DB/OPCUA-Connector), first release open.
  It finds KairoX and asks for access (ADR 0024)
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
