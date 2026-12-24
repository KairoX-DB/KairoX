---
title: Design decisions
description: Summaries of the architecture decision records behind KairoX.
---

Significant decisions are recorded as ADRs in
[`docs/adr`](https://github.com/KairoX-DB/KairoX/tree/main/docs/adr). Summaries:

| ADR | Decision | Why |
|---|---|---|
| [0002](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0002-cassandra-first-storage-abstraction.md) | Cassandra 5.0.7+ first, behind storage traits; Postgres later | Users know how to run Cassandra; traits keep other backends possible |
| [0003](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0003-drop-graphite.md) | No Graphite ingest | Dotted names carry no real tags; smaller core and attack surface |
| [0004](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0004-connectors-over-grpc.md) | OPC UA, MQTT and other plant protocols as separate connectors over gRPC | Keeps core small; connectors release on their own schedule |
| [0005](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0005-frontend-react-vite-tabler.md) | Web UI with React, TypeScript, Vite and Tabler | Modern, testable SPA that uses only the public API |
| [0006](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0006-security-model.md) | Access modes, mandatory admin password, API keys, per-metric ACL | Industrial compliance needs identification and access control |
| [0007](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0007-gossip-wal-split-clusters.md) | Gossip discovery, local WAL, split read and write datacenters | Scale to a billion points per hour without losing data |
| [0008](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0008-linux-first.md) | Linux-first | Production historians run on Linux; Windows stays a dev platform |
| [0009](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0009-cargo-workspace-layout.md) | Cargo workspace of focused crates | Clear dependency rules; only storage crates touch a database |
| [0015](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0015-kafka-tier.md) | Optional Kafka / Redpanda tier, pure-Rust client, offsets committed after the store write | Survive the loss of an ingest disk; rates beyond one Cassandra cluster |
| [0016](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0016-cluster-membership-and-routing.md) | Cluster gossip and write forwarding over the authenticated gRPC port, Cassandra lease for the leader (amends 0007) | UDP gossip could not be authenticated or encrypted |
| [0020](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0020-acl-tags-certificates-limits.md) | Series-level access by tag, client-certificate login, per-user/group/key limits, Kafka TLS and SASL | Teams and sites sharing one historian; plant PKI for machines; one caller cannot starve the rest |
| [0021](https://github.com/KairoX-DB/KairoX/blob/main/docs/adr/0021-electronic-signatures.md) | Opt-in electronic signatures per kind of action, checked in the auth middleware and stored with the audit event | 21 CFR Part 11 and EU GMP Annex 11 sites must show who approved each change, and why |

## Connectors

Plant protocols are separate processes talking to a node over a versioned
gRPC API. They authenticate with API keys, are limited by the ACL, reuse the
WAL for store-and-forward, and declare a JSON schema for their settings so
the UI can render a form. Planned connectors:

- OPC UA client
- MQTT and Sparkplug B
- OTLP metrics
- Edge store-and-forward agent
- OPC UA Historical Access server
- Modbus TCP
