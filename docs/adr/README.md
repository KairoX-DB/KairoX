# Architecture decision records

One file per decision, numbered, never rewritten once accepted (write a new
ADR that supersedes it instead). Template: [0000-template.md](0000-template.md).

| # | Decision | Status |
|---|---|---|
| [0001](0001-record-architecture-decisions.md) | Record architecture decisions | Accepted |
| [0002](0002-cassandra-first-storage-abstraction.md) | Cassandra 5.0.7+ first, behind storage traits | Accepted |
| [0003](0003-drop-graphite.md) | Drop Graphite ingest | Accepted |
| [0004](0004-connectors-over-grpc.md) | Plant protocols as separate connectors over gRPC | Accepted |
| [0005](0005-frontend-react-vite-tabler.md) | Web UI with npm, React, Vite and Tabler | Accepted |
| [0006](0006-security-model.md) | Security model: access modes, accounts, API keys, ACL | Accepted |
| [0007](0007-gossip-wal-split-clusters.md) | Gossip discovery, local WAL, split read/write clusters | Accepted |
| [0008](0008-linux-first.md) | Linux-first | Accepted |
| [0009](0009-cargo-workspace-layout.md) | Cargo workspace layout | Accepted |
| [0010](0010-drop-telnet.md) | Drop the telnet protocol (amends 0003, 0004, 0006) | Accepted |
| [0011](0011-background-jobs.md) | Background jobs for export, import and backup | Accepted |
| [0012](0012-scheduled-jobs.md) | Scheduled jobs (amends 0011) | Accepted |
| [0013](0013-rollups.md) | Rollups | Accepted |
| [0014](0014-users-groups-acl-audit.md) | Users, groups, metric access rules and audit log (extends 0006) | Accepted |
| [0015](0015-kafka-tier.md) | Optional Kafka / Redpanda tier (extends 0007) | Accepted |
| [0016](0016-cluster-membership-and-routing.md) | Cluster membership and write routing over gRPC (amends 0007) | Accepted |
| [0017](0017-assets-and-ingest-compression.md) | ISA-95 assets and compression at ingest | Accepted |
| [0018](0018-wal-peer-replication.md) | WAL peer replication and unflushed tails in queries (amends 0007, 0016) | Accepted |
| [0019](0019-compressed-point-blocks.md) | Compressed point blocks (Gorilla) and CQL-level database snapshots | Accepted |
| [0020](0020-acl-tags-certificates-limits.md) | Series-level access, client-certificate login, per-caller limits, Kafka TLS and SASL (extends 0006, 0014, 0015) | Accepted |
| [0021](0021-electronic-signatures.md) | Electronic signatures (21 CFR Part 11, EU GMP Annex 11) | Accepted |
| [0022](0022-sl2-sign-in-and-audit-controls.md) | IEC 62443 SL2 sign-in and audit controls (notice, key expiry, lockout, CSP, audit-safe changes) | Accepted |
| [0023](0023-embedded-mcp-server.md) | MCP server inside KairoX, on top of the REST API | Accepted |
| [0024](0024-connector-requests.md) | Connectors find KairoX and ask for access (extends 0004, 0006) | Accepted |
| [0025](0025-events-add-on.md) | Events are an add-on in a container of its own | Accepted |
| [0027](0027-keep-confirmed-points.md) | Keep confirmed points in the write-ahead log for a while (amends 0007, 0018) | Accepted |
| [0028](0028-late-values-in-rollups.md) | Roll-ups that follow late, corrected and deleted values (extends 0013) | Accepted |
| [0029](0029-data-types.md) | Data types: a type on every value, arrays, and a lock per metric | Accepted |
