# Roadmap

About 60 weeks with 3 Rust engineers and 1 frontend engineer (a guess;
durations scale with team size). Each phase starts only when the previous
phase's gate holds.

| Phase | Deliverables | Gate |
|---|---|---|
| **0 Foundations** | Workspace with storage traits (this repo); golden-test harness against KairosDB 1.3 in Docker; ingest and query benchmarks; CI on Linux | Golden harness green on the prototype's features |
| **1 Compatible core** | REST ingest; binary WAL and Cassandra-down buffering; Cassandra backend with the new schema; tag index; tag filters and group_by; 15 aggregators; metricnames, query/tags, delete, health, version; query explorer UI; HTTPS and Cassandra TLS; admin password, API keys | An existing KairosDB client and dashboard work unchanged |
| **2 Full parity** | Remaining 8 aggregators; time, value and bin group_by; rollups with UI; metadata and admin APIs; query cache and kill query; KairosDB import; users, groups, ACL, mixed mode, audit log; every setting in the UI; connector interface and SDK; historian features (quality, two timestamps, corrections, annotations, historian aggregates, string/bool/state values) | All KairosDB 1.3 golden tests pass |
| **3 Scale-out** | Node roles; 4,096-shard routing; gossip and auto-discovery; dc_write / dc_read split; cluster UI; optional Kafka tier; node-to-node mTLS; load test at 1 billion points per hour; ISA-95 asset tree; deadband and swinging-door compression | Sustains 280,000 points/s with one node down |
| **4 Hardening** | WAL replication to a peer; query nodes reading WAL tails; Gorilla point blocks; Cassandra snapshot backup from the UI; tag conditions in ACL; client-certificate login; per-user and per-key limits; Kafka TLS and SASL; electronic signatures and validation package; IEC 62443 SL2 readiness; in-app alerts | Security review and compliance checklist; 280k points/s gate repeated on 16 GB servers |
| **V2** | Plant historian: roll-ups that stay correct, API changes for a SQL Server connector, retention, and last the plant audit trail; optional add-ons for events (event store, alarm records, batches) and calculated tags; Extension SDK; KairosDB keystore compatibility; Postgres backend; webhook alert connector; full `nodetool` coverage in the UI; Connectors page; Cassandra storage page (free space per data folder, add a disk on any node) | — |

Connectors (OPC UA, MQTT / Sparkplug B, OTLP, edge agent, OPC UA HA server,
Modbus) are released separately after the connector interface lands. They
are not part of phase 4; their packaging (possibly Docker plugins) is still
to be decided.
