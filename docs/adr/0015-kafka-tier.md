# 0015. Optional Kafka / Redpanda tier (extends 0007)

- Status: Accepted
- Date: 2026-12-11

## Context

ADR 0007 gives every ingest node a local write-ahead log and names an
optional Kafka or Redpanda tier for two cases the WAL does not cover: rates
far above what one Cassandra cluster absorbs in real time, and the loss of
an ingest node's disk (a WAL does not survive it). Sites that already run
Kafka also want KairoX writes in a log other systems can read or replay.

Constraints: the tier must be off by default and cost nothing when off;
writes must stay correct (no acknowledged point lost, every value type,
quality code and server timestamp kept); the build must stay pure Rust so
Windows development needs no librdkafka or C toolchain.

## Decision

- A new crate, `kairox-kafka`, with the pure-Rust `rskafka` client (Snappy
  and gzip compression, both pure Rust). Configured under `[kafka]`
  (`enabled`, `brokers`, `topic`, `mode`, `consumer_group`,
  `consumer_count`, `consumer_index`, topic creation, compression, record and
  fetch sizes, request timeout); every key is in the settings registry.
- `mode = "produce"`: the node's store is wrapped so that a write batch is
  appended to the topic and the client is acknowledged only after the
  broker acknowledged every record. The topic replaces the local WAL as the
  acknowledgement point. A broker that does not answer within
  `request_timeout_ms` gives the client 503, so it retries.
- Records carry the WAL codec (`kairox_wal::codec`, which starts with a
  version byte) and a `kairox-format: wal` header. Batches are spread over
  partitions by XXH3 of the metric and tags, so one series' writes stay in
  one partition, in order. Writes larger than `max_record_bytes` are split.
- `mode = "consume"`: the node reads its partitions and writes the batches
  into the backend (Cassandra or memory) through the `Storage` trait,
  bypassing the local WAL, because the topic is already the durable buffer.
  A partition's offset is committed only after the backend accepted the
  write: at-least-once. A replay rewrites the same (series, timestamp) with
  the same value, which is harmless. A failed store write is retried with
  backoff and the offset does not move. `mode = "both"` does both.
- Committed offsets live in the backend's metadata store (service
  `kairox.kafka.offsets`, key `<consumer_group>/<topic>`, one entry per
  partition), next to the data they describe. `rskafka` has no consumer
  groups, so Kafka's own offset storage is not used.
- Partition assignment is static: consumer `consumer_index` of
  `consumer_count` reads partitions `p % consumer_count == consumer_index`.
  On Kubernetes the index comes from the StatefulSet pod name
  (`KAIROX_KAFKA_CONSUMER_INDEX`). The partition list is re-read every
  30 seconds, so added partitions are picked up.
- An offset that retention already removed is logged as an error, counted
  (`kairox_kafka_offset_resets_total`) and the consumer continues from the
  earliest record. A record that does not decode is saved to
  `<data_dir>/kafka-dead-letter/` and skipped.
- Metrics `kairox_kafka_*` (records and points produced and consumed,
  errors, consumer lag, commits, assigned partitions) and a Kafka line in
  `GET /api/v1/health/status`.

## Consequences

- Off by default; with it off nothing changes and `rskafka` is idle code.
- With produce on, write latency includes a broker round trip, and the
  broker cluster becomes part of the write path: size it, and use
  `replication_factor = 3` in production. Produce requests ask for the
  acknowledgement of all in-sync replicas (`acks = -1`).
- No dynamic rebalancing: while a consumer is down its partitions wait
  (nothing is lost; lag grows) until it returns or the assignment is
  changed (`consumer_count`, rolling restart). Group membership can come
  with the cluster layer later, using its membership instead of Kafka's.
- A delete does not wait for records still in the topic, so a point written
  before a delete but consumed after it comes back. The WAL path waits for
  its own backlog; the Kafka path documents this gap instead.
- No TLS or SASL to the brokers yet: run the tier on a private network.
- Offsets in the metadata store are visible through the KairosDB metadata
  API under `kairox.kafka.offsets`.
